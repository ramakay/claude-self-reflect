//! The compact card, looked at and pressed the way a terminal does it: by the cell and by the key.
//! Each case runs in a process of its own, for the panel's settings are read once, on a scratch
//! home, and in both looks.
use super::*;
use csr_engine::companion::relay::emit::socket_dir;
use native_cases::pane_home::{args, state_home, write_json, NOW};
use serde_json::Value;
use std::{io::Read, os::unix::net::UnixListener, path::PathBuf, sync::mpsc, thread};

const THREAD: &str = "01a2ae3a-c318-79f3-bfc5-b760e8094fbe";
const CLAUDE: &str = "sess-now";
const MESSAGE: &str = "And the changelog";

fn alone(name: &str, case: impl FnOnce()) {
    if env::var_os("CSR_COMPACT_CASE").is_some() {
        return case();
    }
    // A Linux runner has no GPU: the panel is the classic one there (`companion::panel`).
    if !cfg!(target_os = "macos") && Painter::new(Page::of(10, 6, None)).is_err() {
        eprintln!("{name}: skipped, no GPU here");
        return;
    }
    for look in ["sage", "moss"] {
        let test = format!("pane_mode::compact_cases::{name}");
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env("CSR_COMPACT_CASE", "1")
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_IN_PANE", "1")
            .env("CSR_RUNE_THEME", look)
            .env("CSR_COMPANION_CELL_SCALE", "2.5,1,36")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .env("CSR_NO_AGY", "1")
            .env_remove("CSR_NO_CODEX_COMPACT")
            .env_remove("CSR_RUNE_FLOW")
            .env_remove("CSR_RUNE_SNAPSHOT")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{look}: {said} {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

struct Desk {
    _home: tempfile::TempDir,
    _short: tempfile::TempDir,
    paths: Paths,
    sid: String,
    pane: RunePane,
}
impl Desk {
    /// The panel of a Claude or a Codex session. `clock`: the fixture's, or none for the real one.
    fn new(codex: bool, clock: Option<f64>) -> Self {
        Self::sized(codex, clock, 38, 40)
    }
    fn sized(codex: bool, clock: Option<f64>, cols: usize, rows: usize) -> Self {
        let (home, _) = state_home("02-running");
        // Under a short name: past a length, the folder of the sockets is one for the whole
        // computer.
        let short = tempfile::Builder::new()
            .prefix("cc")
            .tempdir_in("/tmp")
            .unwrap();
        let link = short.path().join("h");
        std::os::unix::fs::symlink(home.path(), &link).unwrap();
        let paths = Paths::new(link);
        assert!(socket_dir(None, &paths.home).starts_with(&paths.home));
        if codex {
            std::fs::write(home.path().join(".test-codex"), "").unwrap();
        }
        let sid = if codex {
            format!("codex:{THREAD}")
        } else {
            CLAUDE.to_owned()
        };
        write_json(
            &paths.home.join(".claude/settings.json"),
            &json!({"enabledPlugins": {"csr-companion@x": true}}),
        );
        State::compact_forget();
        kitty::set_cell_override(Some((26, 58)));
        let size = Page::of(cols, rows, None);
        let mut a = args("main", &sid, cols, rows);
        a.frame = false;
        let pane = built(Pane::new(paths.clone(), &a), clock, None, size).unwrap();
        let mut desk = Self {
            _home: home,
            _short: short,
            paths,
            sid,
            pane,
        };
        desk.rest();
        desk
    }
    fn codex(&self) -> bool {
        self.sid.starts_with("codex:")
    }
    /// What the loop does with a read, down to rest.
    fn rest(&mut self) {
        self.pane.rt.state.compact_tick(true);
        self.pane.rt.update(|s, _| s.draw("due"));
        self.still();
    }
    fn still(&mut self) {
        for _ in 0..80 {
            if !self.pane.rt.frame(0.05) {
                break;
            }
        }
    }
    /// What the loop does between two reads.
    fn beat(&mut self) -> bool {
        let moved = self.pane.rt.state.compact_tick(false);
        if moved {
            self.pane.rt.update(|_, _| {});
            self.still();
        }
        moved
    }
    fn put(&mut self, state: Value) {
        let folder = if self.codex() {
            "codex-compact"
        } else {
            "compact-plan"
        };
        write_json(&self.paths.kept_file(folder, &self.sid).unwrap(), &state);
        self.rest();
    }
    /// One state, as this vendor's compactor writes it.
    fn stand(&mut self, state: &str) {
        let now = NOW;
        if self.codex() {
            // A countdown runs under Auto alone.
            let mode = json!({"mode": if state == "countdown" { "auto" } else { "suggest" }});
            write_json(&self.paths.keep.join("codex-compact/choice.json"), &mode);
        }
        let value = if self.codex() {
            let base = json!({"schema": 1, "thread": THREAD, "state": state, "at": now,
                "rollout": "/none", "stop_at": now, "why": "nothing running in the background",
                "context": {"used": 190_000, "window": 258_400}, "target": 180_589});
            let more = match state {
                "countdown" => json!({"ends_at": now + 16.4}),
                "preparing" => json!({"state": "compacting", "intent": {"at": now}}),
                "compacting" => json!({"intent": {"at": now}, "claim": "start"}),
                "done" => json!({"last": {"by": "csr", "before": 56_000, "after": 15_000}}),
                "fault" => json!({"fault": {"at": now, "turn": "t3", "message": MESSAGE}}),
                "manual_only" => json!({"why": "This Codex session has no shared server."}),
                _ => json!({}),
            };
            merged(base, more)
        } else {
            let more = match state {
                "offer" => json!({"state": "planned", "offer": true}),
                "countdown" => json!({"ends_at": now + 16.4}),
                "preparing" => json!({"state": "compacting", "asked": false}),
                "compacting" => json!({"asked": true}),
                "cancelled" => json!({"state": "planned", "cancelled": true}),
                "skipped" => json!({"state": "planned", "failed": "a turn ran"}),
                "done" => json!({"state": "none", "done": {"before": 56_000, "after": 15_000}}),
                _ => json!({}),
            };
            merged(
                json!({"state": state, "at": now, "ctx": 214_000, "text": "x",
                    "why": "commit 6369e6b landed"}),
                more,
            )
        };
        self.put(value);
    }

    fn says(&self, words: &str) -> bool {
        let plain = |t: &str| t.replace('\u{2011}', "-");
        let all = self.pane.rt.elements();
        all.iter().any(|e| {
            !e.exiting
                && e.text
                    .as_deref()
                    .is_some_and(|t| plain(t).contains(&plain(words)))
        })
    }

    /// Every cell whose press goes to the button with this key.
    fn cells(&self, key: &str) -> Vec<(u16, u16)> {
        let (cols, rows) = (self.pane.size.cols as u16, self.pane.size.rows as u16);
        (0..rows)
            .flat_map(|row| (0..cols).map(move |col| (col, row)))
            .filter(|&(col, row)| {
                let (x, y) = self.pane.size.point(col, row);
                self.pane.goal_at(x, y).as_deref() == Some(key)
            })
            .collect()
    }

    fn click(&mut self, key: &str) {
        let cells = self.cells(key);
        assert!(cells.len() >= 3, "{key}: {} cells", cells.len());
        let (col, row) = cells[cells.len() / 2];
        self.pane.click(col, row);
        self.still();
        self.beat();
    }

    /// The page that explains the context.
    fn context(&mut self) {
        self.pane.rt.update(|s, _| {
            s.expanded = Some(5);
            s.draw("expand card")
        });
        self.rest();
    }
}
fn merged(mut base: Value, more: Value) -> Value {
    for (key, value) in more.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

/// The engine Claude Code runs, for as many presses as `answers` has.
fn engine(paths: &Paths, answers: Vec<&'static str>) -> mpsc::Receiver<Value> {
    let dir = socket_dir(None, &paths.home);
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join(format!("sess-now-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let (said, heard) = mpsc::channel();
    thread::spawn(move || {
        for did in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut all = vec![];
            let mut chunk = [0u8; 1024];
            let body = loop {
                let n = stream.read(&mut chunk).unwrap();
                all.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&all).into_owned();
                let body = text.split_once("\r\n\r\n").map(|(_, body)| body);
                if let Some(Ok(body)) = body.map(serde_json::from_str::<Value>) {
                    break body;
                }
            };
            let answer = json!({"known": true, "did": did}).to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
                answer.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(answer.as_bytes()).unwrap();
            said.send(body).unwrap();
        }
        let _ = std::fs::remove_file(path);
    });
    heard
}

#[test]
fn the_setting_is_seen_and_changed_on_the_context_page() {
    alone(
        "the_setting_is_seen_and_changed_on_the_context_page",
        || {
            let native = "Codex compacts at the end of a turn";
            let mut desk = Desk::new(true, Some(NOW));
            desk.stand("idle");
            desk.context();
            assert!(desk.says("For every Codex session"));
            assert!(
                desk.says("compacts only when you press"),
                "Ask is the default"
            );
            assert!(!desk.says(native));
            for (id, mode, words) in [
                ("auto", "auto", native),
                ("off", "off", "Self-Reflect never compacts"),
                ("ask", "suggest", "compacts only when you press"),
            ] {
                desk.click(&format!("compact-set-{id}"));
                let kept = desk.paths.keep.join("codex-compact/choice.json");
                let kept: Value = serde_json::from_slice(&std::fs::read(kept).unwrap()).unwrap();
                assert_eq!(kept["mode"], mode);
                assert!(desk.says(words), "{id}");
            }
            // Claude's goes to its own engine.
            let mut desk = Desk::new(false, Some(NOW));
            desk.context();
            assert!(desk.says("For every Claude session"));
            let heard = engine(&desk.paths, vec!["set"]);
            desk.click("compact-set-auto");
            let ask = heard.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                (&ask["do"], &ask["value"]),
                (&json!("setting"), &json!("auto"))
            );
        },
    );
}
