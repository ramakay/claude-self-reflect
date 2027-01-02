//! The dreamer's tests: the removed TypeScript companion's, one for one by name, and the rest
//! of what the module does.
//!
//! The rig carries the real band (`band::register_with` and `register_late`, on a pretend
//! machine and pane). Where a TypeScript test looked for a note in the band, pressed one of its
//! buttons or let two prompts pass, the test here draws the band, presses the button by its
//! label and sends the prompt through the `digit` entries, the band's lifecycle among them. A
//! few tests still read the `view` row (`up`), where the TypeScript asked only whether a dream
//! was kept; they do not claim the band drew it.

use super::{outside::fake::Fake, text::*, *};
use crate::companion::{
    app::{
        band::{
            self,
            tests::kit::{self as bandkit},
        },
        pace,
    },
    relay::{
        dispatch::testing::{fixture_in, until, Fixture},
        host::fake::World,
    },
};
use std::sync::Mutex;

const SID: &str = "sess-1";

const BRIEF: &str = "Things the person built in other sessions that came up in this work:\n* \
    skill notes-sync: built over 2 sessions, latest 08-26 [session dc24d328]";
const DREAM_LINE: &str = "What if the notes also read your side branches, so this week’s work \
    gets notes before it reaches main?";

fn reply_of(line: &str, title: &str, body: &str) -> String {
    format!("dream: {line}\nexplain:\n**{title}**\n{body}")
}

/// What a fork costs where a test says nothing: the four counts.
fn used_usage() -> Value {
    json!({ "input_tokens": 900, "output_tokens": 100, "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": 40_000 })
}

/// What a step of Claude's reports: the same counts, and the model.
fn usage() -> Value {
    let mut usage = used_usage();
    usage["model"] = json!("opus");
    usage
}

/// A fake Claude Code whose `/config` says dreams are `dreams` (`None`: no row, so the default).
fn world(dreams: Option<bool>) -> World {
    let mut world = World::default();
    let rows = match dreams {
        Some(on) => json!([{ "key": "csr-companion.dreams", "label": "Dreams",
            "kind": "boolean", "value": on }]),
        None => json!([]),
    };
    let list = world.script.entry("config.list".into()).or_default();
    for _ in 0..3000 {
        list.push_back(Ok(rows.clone()));
    }
    world
}

fn replies(list: &[String]) -> World {
    World {
        replies: list.to_vec(),
        ..world(Some(true))
    }
}

type Kept = Arc<Mutex<Vec<(String, Value)>>>;

struct Rig {
    fx: Fixture,
    table: Table,
    out: Arc<Fake>,
    kept: Kept,
    next: Mutex<u32>,
}

fn rig_in(world: World, sid: &str) -> Rig {
    let kept: Kept = Arc::default();
    let seen = kept.clone();
    let keep: pace::Keep = Arc::new(move |cwd, record| {
        seen.lock().unwrap().push((cwd, record));
        Box::pin(async {})
    });
    let out = Arc::new(Fake::new(keep.clone(), BRIEF));
    let mut table = Table::new();
    band::register_with(&mut table, bandkit::gear().seams);
    pace::register_with(&mut table, keep.clone());
    register_with(&mut table, out.clone());
    band::register_late(&mut table);
    let fx = fixture_in(world, sid);
    pace::install_keep(&fx.cx, &keep);
    Rig {
        fx,
        table,
        out,
        kept,
        next: Mutex::new(0),
    }
}

fn rig(world: World) -> Rig {
    rig_in(world, SID)
}

impl Rig {
    fn cx(&self) -> Ctx {
        self.fx.cx.clone()
    }

    fn records(&self) -> Vec<Value> {
        let kept = self.kept.lock().unwrap();
        kept.iter().map(|(_, record)| record.clone()).collect()
    }

    fn find(&self, which: impl Fn(&Value) -> bool) -> Option<Value> {
        self.records().into_iter().find(|record| which(record))
    }

    fn of_kind(&self, kind: &str) -> Vec<Value> {
        let records = self.records().into_iter();
        records.filter(|record| record["kind"] == kind).collect()
    }

    fn looks(&self) -> Vec<Value> {
        self.of_kind("look")
    }

    fn outcomes(&self, outcome: &str) -> usize {
        let looks = self.looks().into_iter();
        looks.filter(|look| look["outcome"] == outcome).count()
    }

    fn row(&self, sid: &str, key: &str) -> Value {
        let row = self.fx.cx.store.get(sid, key).unwrap();
        row.unwrap_or(Value::Null)
    }

    fn put(&self, sid: &str, key: &str, value: Value) {
        self.fx.cx.store.set(sid, key, &value).unwrap();
    }

    fn forks(&self) -> Vec<String> {
        self.fx.host.seen.lock().unwrap().forks.clone()
    }

    /// The line of the dream in the session's `view` row, if one is up.
    fn up(&self) -> Option<String> {
        let view = self.row(SID, "view");
        view["note"]["line"].as_str().map(str::to_string)
    }

    /// The `/after` of every entry of `key`: each entry gets what its own `/event` left.
    async fn after(&self, key: &str, cx: &Ctx, e: Value, packed: &Option<Value>) {
        for (at, entry) in self.table.entries(key).iter().enumerate() {
            let Some(after) = &entry.after else {
                continue;
            };
            let rows = packed.as_ref().and_then(Value::as_array);
            let left = rows
                .and_then(|rows| rows.iter().find(|row| row[0].as_u64() == Some(at as u64)))
                .map(|row| row[1].clone());
            let own = Ctx { left, ..cx.clone() };
            after(own, e.clone()).await.unwrap();
        }
    }

    async fn step_at(&self, cx: &Ctx, turn: &str, index: u32, agent: Option<&str>) {
        let mut e = json!({ "turnId": turn, "index": index, "model": "opus",
            "messageCount": 4 });
        if let Some(agent) = agent {
            e["agentId"] = json!(agent);
        }
        let result = json!({ "turnId": turn, "index": index, "answer": "", "toolUses": [],
            "stopReason": "end_turn", "usage": usage() });
        self.after("step", cx, json!({ "e": e, "result": result }), &None)
            .await;
        // A look a step started runs while the next step comes, as the TypeScript's did.
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
    }

    /// `n` steps of a turn (the test file's `steps`): the main session's continue the turn's
    /// index where the last call stopped, `from` replays the indexes from there, a subagent's
    /// start at 0.
    async fn steps(&self, cx: &Ctx, n: u32, agent: Option<&str>, from: Option<u32>) {
        for k in 0..n {
            let index = match (from, agent) {
                (Some(from), _) => from + k,
                (None, Some(_)) => k,
                (None, None) => {
                    let mut next = self.next.lock().unwrap();
                    *next += 1;
                    *next - 1
                }
            };
            self.step_at(cx, "turn-1", index, agent).await;
        }
    }

    async fn go(&self, n: u32) {
        let cx = self.cx();
        self.steps(&cx, n, None, None).await;
    }
}

// 10-12 19:51: "instead of compacting", 22 and 29 minutes after the person settled on compacting.
const DECIDED: [&str; 2] = [
    "understood, one thing i manually do repeatedly is once context goes 180-250 mark based on \
     where we are i compact to avoid exchanges",
    "done here means i will never fire compact just notice that is going to happen, on \
     unattended sessions and with optin it should just trigger",
];
const RESTART_LINE: &str = "What if an unattended session at the top of your band restarted \
    fresh with CSR's recap, instead of compacting?";
const RESTART_TITLE: &str = "Restarting could beat compacting";
const RESTART_TEXT: &str = "* CSR could start a fresh session with its recap, rather than run a \
    compaction.\n* On 06-10 you wrote \"my vision: you kill a session, you restart\" [session \
    0bab445f].";

fn restart() -> Dream {
    Dream {
        line: RESTART_LINE.into(),
        title: RESTART_TITLE.into(),
        text: RESTART_TEXT.into(),
    }
}

fn plain(line: &str, text: &str) -> Dream {
    Dream {
        line: line.into(),
        title: "t".into(),
        text: text.into(),
    }
}

// ---------------------------------------------------------------- You should know's fork

const YSK_BRIEF: &str = "Files Claude handled lately, newest first: hooks/register.tsx (12×).\n\
    \n\
    Code that changed after one of the person's past sessions, or this one before its last \
    compaction, worked on it:\n\
    * handle in src/setup.rs changed [commit fdaba23, session 3f2a91c0]\n\
    \n\
    Rules the person set for these files:\n\
    * never block Claude Code from a hook [session 1e0e1cf4]\n\
    \n\
    Lines the person typed in past sessions, in their own words, that sit close to this work:\n\
    - 07-11 (demo-app): “what if there was a free station” [session 142ef262]\n\
    \n\
    Dreams already offered here, and what the person answered:\n\
    - 10-12: “What if the recap…” [helpful]";
const YSK_PROMPT: &str =
    "## Overview\n\nlearn: none\n\n## Conclusion\n\nSay learn: none when in doubt.";

/// `path` posted as the relay posts it; the calls the engine asks of Claude Code are answered
/// with nothing, until the reply is final.
async fn posted(
    app: &Arc<crate::companion::relay::dispatch::App>,
    path: &str,
    body: Value,
) -> Value {
    let mut body = body;
    body["v"] = json!(env!("CARGO_PKG_VERSION"));
    let mut reply = app.handle(path, &body).await;
    while reply.get("calls").is_some() {
        let results: Vec<Value> = reply["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|call| json!({ "id": call["id"], "v": null }))
            .collect();
        let step = json!({ "v": env!("CARGO_PKG_VERSION"), "id": reply["id"], "results": results });
        reply = app.handle("/step", &step).await;
    }
    reply
}

#[path = "tests/dream_tests.rs"]
mod dream_tests;

#[path = "tests/dream_fork_tests.rs"]
mod dream_fork_tests;

#[path = "tests/fleet_lb_tests.rs"]
mod fleet_lb_tests;

mod neon_tests;

mod verdict_tests;

mod ysk_tests;
