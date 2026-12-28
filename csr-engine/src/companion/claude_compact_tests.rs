//! What a panel reads of Claude's compactor, and its press over the engine's socket.

use super::*;
use crate::companion::{compact_press, private};
use std::{os::unix::net::UnixListener, thread};

const SID: &str = "0f7d2c1a-4b1e-4c55-9d0f-6a2b9f1c7e55";
const NOW: f64 = 1_792_320_000.;

struct Home {
    _dir: tempfile::TempDir,
    paths: Paths,
}
impl Home {
    /// A short path: a socket's name has a limit, and past it the folder is a shared one.
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("cc")
            .tempdir_in("/private/tmp")
            .or_else(|_| tempfile::Builder::new().prefix("cc").tempdir_in("/tmp"))
            .unwrap();
        let paths = Paths::new(dir.path().into());
        std::fs::create_dir_all(paths.home.join(".claude")).unwrap();
        let this = Self { _dir: dir, paths };
        this.settings(json!({"enabledPlugins": {"csr-companion@x": true}}));
        this
    }
    fn settings(&self, value: Value) {
        std::fs::write(
            self.paths.home.join(".claude/settings.json"),
            value.to_string(),
        )
        .unwrap();
    }
    fn put(&self, folder: &str, value: Value) {
        let file = self.paths.kept_file(folder, SID).unwrap();
        private::write_atomic(&file, &value.to_string(), &self.paths.keep).unwrap();
    }
    fn view(&self) -> Value {
        compact_press::view(&self.paths, SID, NOW)
    }
    fn state(&self) -> String {
        self.view()["state"].as_str().unwrap().to_owned()
    }
    fn keys(&self) -> Vec<String> {
        let view = self.view();
        let all = view["actions"].as_array().unwrap().iter();
        all.map(|a| a["key"].as_str().unwrap().to_owned()).collect()
    }
    /// An engine that answers each ask with `did`, and what it was asked.
    fn engine(&self, name: &str, answer: Value) -> thread::JoinHandle<Value> {
        let dir = socket_dir(None, &self.paths.home);
        assert!(dir.starts_with(&self.paths.home), "{}", dir.display());
        std::fs::create_dir_all(&dir).unwrap();
        let listener = UnixListener::bind(dir.join(name)).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut said = vec![];
            let mut chunk = [0u8; 1024];
            let body = loop {
                let n = stream.read(&mut chunk).unwrap();
                said.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&said).into_owned();
                assert!(text.starts_with("POST /panel HTTP/1.1\r\n"));
                let Some((_, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                if let Ok(body) = serde_json::from_str::<Value>(body) {
                    break body;
                }
            };
            let answer = answer.to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
                answer.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(answer.as_bytes()).unwrap();
            body
        })
    }
}

#[test]
fn each_state_of_the_plan_file_has_one_name_and_its_own_keys() {
    let h = Home::new();
    assert_eq!((h.state().as_str(), h.keys().len()), ("idle", 0));
    let plan = |value: Value, state: &str, keys: &[&str]| {
        h.put("compact-plan", value);
        assert_eq!(h.state(), state);
        assert_eq!(h.keys(), keys, "{state}");
    };
    plan(
        json!({"at": NOW, "state": "countdown", "ends_at": NOW + 16.5, "ctx": 214_000, "text": "x"}),
        "countdown",
        &["1", "0"],
    );
    assert_eq!(h.view()["seconds_left"], 17.);
    // The engine ended in the middle of it: nobody counts any more.
    plan(
        json!({"at": NOW - 30., "state": "countdown", "ends_at": NOW - 10., "text": "x"}),
        "idle",
        &[],
    );
    plan(
        json!({"at": NOW, "state": "planned", "offer": true, "ctx": 214_000}),
        "offer",
        &["1", "0"],
    );
    plan(
        json!({"at": NOW, "state": "planned", "wait": "your answer"}),
        "planned",
        &[],
    );
    plan(
        json!({"at": NOW, "state": "planned", "cancelled": true}),
        "cancelled",
        &[],
    );
    plan(
        json!({"at": NOW, "state": "planned", "failed": "a turn ran"}),
        "skipped",
        &[],
    );
    plan(
        json!({"at": NOW, "state": "compacting", "asked": false}),
        "compacting",
        &["0"],
    );
    plan(
        json!({"at": NOW, "state": "compacting", "asked": true}),
        "compacting",
        &[],
    );
    plan(
        json!({"at": NOW - 9e3, "state": "planned", "offer": true}),
        "idle",
        &[],
    );
    plan(
        json!({"at": NOW, "state": "none", "done": {"before": 214_000, "after": 21_000}}),
        "done",
        &[],
    );
    assert_eq!(h.view()["last"]["after"], 21_000);
}

#[test]
fn a_compact_the_person_or_claude_code_starts_is_told_apart_and_has_no_cancel() {
    let h = Home::new();
    for (trigger, by) in [("manual", "you"), ("auto", "claude")] {
        h.put("compacting", json!({"at": NOW - 3., "trigger": trigger}));
        let view = h.view();
        assert_eq!(
            (&view["state"], &view["by"]),
            (&json!("compacting"), &json!(by))
        );
        assert!(h.keys().is_empty());
    }
    h.put("compacting", json!({"ended": true}));
    assert_eq!(h.state(), "idle");
}

#[test]
fn the_setting_is_the_plugins_and_a_plugin_that_is_off_is_manual_only() {
    let h = Home::new();
    assert_eq!(h.view()["setting"], "Ask", "the default");
    for (value, word) in [("auto", "Auto"), ("suggest", "Ask"), ("off", "Off")] {
        h.settings(
            json!({"enabledPlugins": {"csr-companion@x": true}, "pluginConfigs":
            {"csr-companion@x": {"options": {"autoCompact": value}}}}),
        );
        assert_eq!(h.view()["setting"], word);
    }
    h.put(
        "compact-plan",
        json!({"at": NOW, "state": "planned", "offer": true}),
    );
    assert_eq!(h.state(), "idle", "Off offers nothing");
    std::fs::remove_file(h.paths.kept_file("compact-plan", SID).unwrap()).unwrap();
    h.settings(json!({}));
    assert_eq!(h.state(), "manual_only");
    assert_eq!(h.view()["can_set"], false);
}

#[test]
fn a_press_reaches_the_sessions_own_engine_and_repeats_its_answer() {
    for (id, ask, did, want) in [
        (
            "cancel",
            json!({"do": "cancel"}),
            "cancelled",
            Did::Cancelled,
        ),
        ("cancel", json!({"do": "cancel"}), "late", Did::Late),
        ("now", json!({"do": "now"}), "now", Did::Now),
        ("cancel", json!({"do": "cancel"}), "nothing", Did::Nothing),
        (
            "ask",
            json!({"do": "setting", "value": "suggest"}),
            "set",
            Did::Set,
        ),
    ] {
        let h = Home::new();
        // Another window's engine does not know the session; a dead one refuses.
        let other = h.engine("ffffffff-1.sock", json!({"known": false}));
        let dead = socket_dir(None, &h.paths.home).join("0f7d2c1a-0.sock");
        drop(UnixListener::bind(dead).unwrap());
        let own = h.engine("0f7d2c1a-2.sock", json!({"known": true, "did": did}));
        assert_eq!(compact_press::press(&h.paths, SID, id), want);
        let mut heard = own.join().unwrap();
        assert_eq!(heard["sid"], SID);
        heard.as_object_mut().unwrap().remove("sid");
        assert_eq!(heard, ask);
        drop(other);
    }
}

/// Claude Code writes the setting and reloads the plugin: the engine is gone before it answers.
#[test]
fn a_setting_that_was_written_counts_without_an_answer() {
    let h = Home::new();
    let dir = socket_dir(None, &h.paths.home);
    std::fs::create_dir_all(&dir).unwrap();
    let listener = UnixListener::bind(dir.join("0f7d2c1a-3.sock")).unwrap();
    let file = h.paths.home.join(".claude/settings.json");
    let engine = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let options = json!({"options": {"autoCompact": "auto"}});
        let settings = json!({"pluginConfigs": {"csr-companion@x": options}});
        std::fs::write(file, settings.to_string()).unwrap();
        drop(stream);
    });
    assert_eq!(press(&h.paths, SID, "auto"), Did::Set);
    engine.join().unwrap();
}

#[test]
fn with_no_engine_a_cancel_says_where_to_press() {
    let h = Home::new();
    for id in ["cancel", "auto"] {
        assert!(matches!(press(&h.paths, SID, id), Did::Failed(_)), "{id}");
    }
    assert_eq!(
        press(&h.paths, SID, "cancel"),
        Did::Failed(UNREACHED.into())
    );
    assert_eq!(
        compact_press::press(&h.paths, "agy:x", "cancel"),
        Did::Nothing
    );
    assert!(compact_press::view(&h.paths, "agy:x", NOW).is_null());
}
