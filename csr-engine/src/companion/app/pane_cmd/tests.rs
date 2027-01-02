//! The pane_cmd tests: the TypeScript ones of the removed `companion.test.ts` that are about
//! `/csr`, the pane, its refresh and the pane opened, on a fake Claude Code and a fake `Outside`.

use super::*;
use crate::companion::relay::{
    dispatch::testing::{fixture_in, run, Fixture},
    host::fake::World,
};
use std::sync::Mutex;

const ENGINE: &str = "/home/u/.local/bin/csr-engine";

fn rows() -> Value {
    json!([
        { "file": "src/setup.rs", "symbol": "handle", "verb": "changed", "oid": "fdaba2308c80",
            "date": "2026-09-21", "subject": "fix(installer)" },
        { "file": "src/lib.rs", "symbol": null, "verb": "changed", "oid": "fdaba2308c80",
            "date": "2026-09-21", "subject": "fix(installer)" },
    ])
}

fn shifts() -> Value {
    json!({
        "repo": "/repo", "total": 2,
        "status": "☾ CSR · 0 dreams/7d · 1 changed since · reminded agent 3×/7d · 0 tok",
        "reminded_7d": 3, "shifts": rows(), "changes_total": 1,
        "changes": [{ "conversation": "c1", "title": "remove the dream statusline",
            "current": false, "talked": "2026-09-20", "commits": 1, "shifts": rows() }],
        "dreams": [], "dreams_7d": 0, "dream_tokens_7d": 0,
    })
}

/// What `Outside` is asked, and what it answers.
struct Fake {
    herdr: bool,
    /// The shifts data; none: the read timed out.
    data: Mutex<Option<Value>>,
    asked: Mutex<Vec<(String, String)>>,
    runs: Mutex<Vec<Vec<String>>>,
    /// The session a panel shows and draws now.
    drawn: Mutex<Option<String>>,
}

impl Fake {
    fn new(herdr: bool, data: Option<Value>) -> Arc<Self> {
        Arc::new(Self {
            herdr,
            data: Mutex::new(data),
            asked: Mutex::default(),
            runs: Mutex::default(),
            drawn: Mutex::default(),
        })
    }

    fn runs(&self) -> Vec<Vec<String>> {
        self.runs.lock().unwrap().clone()
    }

    fn ran(&self, sub: &str) -> Option<Vec<String>> {
        self.runs()
            .into_iter()
            .find(|argv| argv.get(2).map(String::as_str) == Some(sub))
    }
}

fn ran(stdout: Value) -> Option<Ran> {
    Some(Ran {
        code: 0,
        stdout: stdout.to_string(),
    })
}

#[async_trait]
impl Outside for Fake {
    async fn shifts(&self, cwd: &str, sid: &str) -> Option<Value> {
        self.asked.lock().unwrap().push((cwd.into(), sid.into()));
        self.data.lock().unwrap().clone()
    }

    fn env(&self, name: &str) -> Option<String> {
        match name {
            "HERDR_PANE_ID" if self.herdr => Some("w2:p1".into()),
            "HERDR_BIN_PATH" if self.herdr => Some("/bin/herdr".into()),
            _ => None,
        }
    }

    async fn run(&self, argv: Vec<String>) -> Option<Ran> {
        self.runs.lock().unwrap().push(argv.clone());
        match argv.get(2).map(String::as_str) {
            Some("get") => ran(json!({ "result": { "pane": {
                "pane_id": argv[3], "tab_id": "w2:t1", "workspace_id": "w2" } } })),
            Some("list") => {
                // Only Claude's own space.
                if argv.get(3).map(String::as_str) != Some("--workspace")
                    || argv.get(4).map(String::as_str) != Some("w2")
                {
                    return ran(json!({ "result": { "panes": [] } }));
                }
                ran(json!({ "result": { "panes": [
                    { "pane_id": "w2:p1", "tab_id": "w2:t1" },
                    { "pane_id": "w2:p2", "tab_id": "w2:t1", "label": "Shifts" },
                ] } }))
            }
            Some("split") => ran(json!({ "result": { "pane": { "pane_id": "w2:p9" } } })),
            _ => ran(json!({})),
        }
    }

    fn engine(&self) -> Option<String> {
        Some(ENGINE.into())
    }

    fn panel_draws(&self, sid: &str) -> bool {
        self.drawn.lock().unwrap().as_deref() == Some(sid)
    }
}

struct Rig {
    fx: Fixture,
    table: Table,
    outside: Arc<Fake>,
}

/// A fake Claude Code whose `/config` row for dreams is `on`, for the next 60 reads.
fn world(dreams: bool, refused: bool) -> World {
    let mut world = World {
        config_refused: refused,
        ..World::default()
    };
    let list = world.script.entry("config.list".into()).or_default();
    for _ in 0..60 {
        list.push_back(Ok(
            json!([{ "key": "csr-companion.dreams", "label": "Dreams",
            "kind": "boolean", "value": dreams }]),
        ));
    }
    world
}

fn rig_with(world: World, outside: Arc<Fake>) -> Rig {
    let mut table = Table::new();
    register_with(&mut table, outside.clone());
    register_late_with(&mut table, outside.clone());
    Rig {
        fx: fixture_in(world, "sess-1"),
        table,
        outside,
    }
}

fn rig(dreams: bool, herdr: bool, data: Value) -> Rig {
    rig_with(world(dreams, false), Fake::new(herdr, Some(data)))
}

fn start() -> Value {
    json!({ "cwd": "/repo", "surface": "terminal", "isInteractive": true, "startedAt": 0 })
}

impl Rig {
    /// The session start, and the background read and open it leaves.
    async fn started(&self) {
        run(&self.table, "start", &self.fx.cx, start()).await;
        self.fx
            .timers
            .advance(0., Arc::new(self.fx.host.clone()))
            .await;
    }

    fn opened(&self) -> Vec<Value> {
        self.fx.host.seen.lock().unwrap().opened.clone()
    }

    fn statuses(&self) -> Vec<Value> {
        self.fx.host.seen.lock().unwrap().statuses.clone()
    }
}

#[tokio::test]
async fn session_start_in_herdr_no_status_line_old_pane_closed_new_split_watches_this() {
    let r = rig(true, true, shifts());
    r.started().await;

    // CSR pins no line under the prompt.
    assert!(r.statuses().contains(&Value::Null));
    assert!(!r.statuses().contains(&json!(shifts()["status"])));
    let runs = r.outside.runs();
    let herdr = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    assert!(runs.contains(
        &[
            vec!["/bin/herdr".to_string()],
            herdr(&["pane", "close", "w2:p2"])
        ]
        .concat()
    ));
    let split = r.outside.ran("split").unwrap();
    for want in ["--pane", "w2:p1", "--direction", "right", "--no-focus"] {
        assert!(
            split.iter().any(|a| a == want),
            "split lacks {want}: {split:?}"
        );
    }
    assert!(runs.contains(
        &[
            vec!["/bin/herdr".to_string()],
            herdr(&["pane", "rename", "w2:p9", "CSR"])
        ]
        .concat()
    ));
    let watcher = runs
        .iter()
        .find(|argv| argv.iter().any(|a| a == "--watch"))
        .unwrap();
    assert_eq!(watcher[..4], ["/bin/herdr", "pane", "run", "w2:p9"]);
    assert_eq!(watcher[4..7], [ENGINE, "companion", "pane"]);
    // A second click on a row types into Claude's pane.
    assert_eq!(
        watcher[watcher.len() - 4..],
        ["--sid", "sess-1", "--agent", "w2:p1"]
    );
    // The data was read in process, for this folder and session.
    assert_eq!(
        *r.outside.asked.lock().unwrap(),
        [("/repo".to_string(), "sess-1".to_string())]
    );
    assert!(r.opened().is_empty());
}
