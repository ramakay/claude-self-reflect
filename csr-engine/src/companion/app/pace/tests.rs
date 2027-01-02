//! The pace's tests: the TypeScript's, one for one, and the rest of what the module does.

use super::*;
use crate::companion::{
    app::{
        band::{self, tests::kit as bandkit},
        dreamer::{self, outside::fake::Fake},
    },
    relay::{
        dispatch::testing::{fixture_in, until, Fixture},
        host::fake::World,
    },
};
use std::{sync::Mutex, time::Duration};

/// What one step of Claude's costs: the four counts of `usage()`.
const LOOK: f64 = 41_000.;
const SID: &str = "sess-1";
const BRIEF: &str = "Things the person built in other sessions that came up in this work:\n* \
    skill notes-sync: built over 2 sessions, latest 08-26 [session dc24d328]";

/// A whole number as the store gives it back.
fn num(x: f64) -> Value {
    json!(x as i64)
}

fn usage() -> Value {
    json!({ "input_tokens": 900, "output_tokens": 100, "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": 40_000, "model": "opus" })
}

/// A fake Claude Code whose `/config` says dreams are `dreams` for the next 3000 reads (the
/// TypeScript tests' `ON` and `{ dreams: false }`).
fn world(dreams: bool, headless: bool) -> World {
    let mut world = World {
        headless,
        ..World::default()
    };
    let rows = json!([{ "key": "csr-companion.dreams", "label": "Dreams",
        "kind": "boolean", "value": dreams }]);
    let list = world.script.entry("config.list".into()).or_default();
    for _ in 0..3000 {
        list.push_back(Ok(rows.clone()));
    }
    world
}

type Kept = Arc<Mutex<Vec<(String, Value)>>>;

struct Rig {
    fx: Fixture,
    table: Table,
    /// The `--keep` records the entries wrote, with the cwd they were written for.
    kept: Kept,
    /// Where the main session's next step continues the turn (the test host's `mainNext`).
    next: Mutex<u32>,
    /// The machine around the dreamer, where the rig has one (`dream_rig_in`).
    out: Option<Arc<Fake>>,
}

const DREAM_LINE: &str = "What if the notes also read your side branches, so this week’s work \
    gets notes before it reaches main?";

fn dream_reply() -> String {
    [
        format!("dream: {DREAM_LINE}"),
        "explain:".to_string(),
        "**Notes could follow side branches**".to_string(),
        "* CSR only checks main, which last moved on 09-21.".to_string(),
        "* On 08-26 you asked for CSR across projects [session dc24d328].".to_string(),
    ]
    .join("\n")
}

/// The pace and the dreamer together, the dreamer on a stand-in machine
/// (`dreamer::outside::fake`), as the TypeScript's host ran them: a look that is due is made,
/// and what it leaves is the dreamer's half of a test.
fn dream_rig_in(world: World, sid: &str) -> Rig {
    let kept: Kept = Arc::default();
    let seen = kept.clone();
    let keep: Keep = Arc::new(move |cwd, record| {
        seen.lock().unwrap().push((cwd, record));
        Box::pin(async {})
    });
    let out = Arc::new(Fake::new(keep.clone(), BRIEF));
    let mut table = Table::new();
    band::register_with(&mut table, bandkit::gear().seams);
    register_with(&mut table, keep.clone());
    dreamer::register_with(&mut table, out.clone());
    band::register_late(&mut table);
    let fx = fixture_in(world, sid);
    install_keep(&fx.cx, &keep);
    Rig {
        fx,
        table,
        kept,
        next: Mutex::new(0),
        out: Some(out),
    }
}

/// A dream rig whose forks answer `replies` (the dream, when none).
fn dream_rig(replies: Vec<String>) -> Rig {
    let world = World {
        replies,
        ..world(true, false)
    };
    dream_rig_in(world, SID)
}

impl Rig {
    fn cx_in(&self, sid: &str) -> Ctx {
        Ctx {
            sid: sid.into(),
            ..self.fx.cx.clone()
        }
    }

    fn records(&self) -> Vec<Value> {
        self.kept
            .lock()
            .unwrap()
            .iter()
            .map(|(_, r)| r.clone())
            .collect()
    }

    fn row(&self, sid: &str, key: &str) -> Value {
        self.fx
            .cx
            .store
            .get(sid, key)
            .unwrap()
            .unwrap_or(Value::Null)
    }

    /// The `--keep` records of one kind.
    fn of_kind(&self, kind: &str) -> Vec<Value> {
        let records = self.records().into_iter();
        records.filter(|record| record["kind"] == kind).collect()
    }

    /// The prompts the forks were made with.
    fn forks(&self) -> Vec<String> {
        self.fx.host.seen.lock().unwrap().forks.clone()
    }

    /// What the band draws now.
    async fn band(&self) -> bandkit::Drawn {
        bandkit::band(&self.table, &self.fx.cx).await
    }

    /// Wait until the band shows text that matches `pattern`.
    async fn band_has(&self, pattern: &str) -> bool {
        for _ in 0..1000 {
            if self.band().await.has(pattern) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        false
    }

    /// Press the band's button labelled `label`.
    async fn press_label(&self, label: &str) {
        let pressed = bandkit::press(&self.table, &self.fx.cx, label).await;
        assert!(pressed, "the band draws a button {label}");
    }

    /// The `/after` of every entry of `key`, in order, as the app runs them.
    async fn after(&self, key: &str, cx: &Ctx, e: Value, left: Option<Value>) {
        for entry in self.table.entries(key) {
            if let Some(after) = &entry.after {
                let own = Ctx {
                    left: left.clone(),
                    ..cx.clone()
                };
                after(own, e.clone()).await.unwrap();
            }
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
        self.after("step", cx, json!({ "e": e, "result": result }), None)
            .await;
        if self.out.is_some() {
            // A look a step started runs while the next step comes, as the TypeScript's did.
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
        }
    }

    /// `n` steps of a turn (test file's `steps`): the main session's continue the turn's index
    /// where the last call stopped, `from` replays the indexes from there, a subagent's start
    /// at 0.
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
}

/// Let the tasks the runtime holds run, and then some time pass.
async fn quiesce() {
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(15)).await;
}

fn put(r: &Rig, sid: &str, key: &str, value: Value) {
    r.fx.cx.store.set(sid, key, &value).unwrap();
}

// ---- the removed TypeScript companion's tests, one for one, by name.
//
// Where a test also asserts what the dreamer does (its forks, `look` records, the band), it
// runs on a dream rig: the pace and the dreamer together, under the real band, which a test
// draws and whose buttons it presses.

#[tokio::test]
async fn on_the_first_look_waits_until_claude_has_spent_10_tokens_for_each_one_it_costs() {
    let r = dream_rig(vec![dream_reply()]);
    let cx = &r.fx.cx;
    r.steps(cx, 6, None, None).await; // 6 steps of Claude's: a look would be 1 in 6, over the share
    assert!(until(|| !r.of_kind("look").is_empty()).await);
    assert_eq!(r.forks(), Vec::<String>::new());
    let records = r.records();
    assert_eq!(records.len(), 2, "{records:?}");
    for (field, want) in [("kind", json!("chapter")), ("why", json!("start"))] {
        assert_eq!(records[0][field], want);
    }
    assert_eq!(records[0]["left"], json!(5));
    assert_eq!(records[0]["of"], json!(5));
    assert_eq!(records[0]["session"], json!(SID));
    for (field, want) in [
        ("kind", json!("look")),
        ("outcome", json!("budget")),
        ("every", json!(6)),
        ("session", json!(SID)),
        // both sides of the check: Claude's 6 steps against the next look's estimate
        ("claude", num(6. * LOOK)),
        ("dreamer", json!(0)),
        ("next", num(LOOK)),
    ] {
        assert_eq!(records[1][field], want, "{field}");
    }
    assert!(fresh(cx), "the dreamer's step entry sees a new step");
    assert_eq!(counted_chapter(cx).unwrap().steps, 6.);
    r.steps(cx, 12, Some("sub-1"), None).await; // a subagent's 12: no spend, no step, no look
    quiesce().await;
    assert_eq!(r.forks(), Vec::<String>::new());
    assert!(!fresh(cx), "a subagent's step is not one of the chapter's");
    assert_eq!(r.row(SID, "chapter")["steps"], json!(6));
    assert_eq!(r.row(SID, "pace")["claude"], num(6. * LOOK));
    r.steps(cx, 6, None, None).await; // 12 steps: 1 in 12, within it
    assert!(r.band_has("What if the notes also read").await);
    assert_eq!(r.row(SID, "pace")["claude"], num(12. * LOOK));
    assert_eq!(r.row(SID, "chapter")["steps"], json!(12));
    let chapters = r.of_kind("chapter");
    assert_eq!(chapters.len(), 1, "one chapter began, none after");
    let forks = r.forks();
    assert_eq!(forks.len(), 1);
    assert!(forks[0].contains(BRIEF));
    assert!(forks[0].contains("dream: none"));
    assert!(forks[0].contains("You should know"));
    let pace = r.row(SID, "pace");
    for (field, want) in [
        ("looks", json!(1)),
        ("dreams", json!(1)),
        ("dreamer", num(LOOK)),
        ("claude", num(12. * LOOK)),
    ] {
        assert_eq!(pace[field], want, "{field}");
    }
    // 4 left in the chapter, spread over the rest of a usual one: (120 - 12) / 4 = 27 steps
    let dreams = r.of_kind("dream");
    assert_eq!(dreams.len(), 1);
    for (field, want) in [
        ("line", json!(DREAM_LINE)),
        ("tokens", num(LOOK)),
        ("session", json!(SID)),
        ("outcome", json!("dream")),
        ("left", json!(4)),
        ("of", json!(5)),
        ("every", json!(27)),
        // the fork's four counts, and the model of the step that started it
        (
            "usage",
            json!({ "input_tokens": 900, "output_tokens": 100, "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 40_000 }),
        ),
        ("model", json!("opus")),
    ] {
        assert_eq!(dreams[0][field], want, "{field}");
    }
    let view = r.row(SID, "view");
    assert_eq!(view["note"]["kind"], "dream");
    let drawn = r.band().await;
    assert!(drawn.has("Dream · "));
    assert!(drawn.has_button("Already thought of it"));
    r.press_label("Learn more").await;
    let explained = r.band().await;
    assert!(explained.has("Notes could follow side branches"));
    assert!(explained.has("this look 41,000 tokens"));
    // Ask the agent: the box is filled, and the dream is adopted, which gives its place back.
    r.press_label("Ask the agent").await;
    let filled = r.fx.host.seen.lock().unwrap().filled.clone();
    assert_eq!(filled.len(), 1);
    assert!(filled[0].starts_with(&format!("“{DREAM_LINE}”")));
    let last = r.records().pop().unwrap();
    assert_eq!(
        (last["kind"].clone(), last["answer"].clone()),
        (json!("answer"), json!("ask_claude"))
    );
    let chapter = r.row(SID, "chapter");
    assert_eq!(
        (chapter["shown"].clone(), chapter["adopted"].clone()),
        (json!(1), json!(1))
    );
    let said = pace_text(
        Some(&pace_of(cx)),
        Some(&chapter_of(cx).await.unwrap()),
        true,
    );
    assert!(said.contains("1 look, 1 dream"), "{said}");
    assert!(
        said.contains("5 of 6 dreams left in this chapter"),
        "{said}"
    );
}

#[tokio::test]
async fn two_sessions_sharing_the_store_keep_their_own_chapters_and_pace_no_restart_no() {
    let r = dream_rig(vec![dream_reply()]);
    let (one, two) = (r.cx_in("sess-1"), r.cx_in("sess-2"));
    let looks = || r.of_kind("look").len();
    r.steps(&one, 4, None, None).await; // sess-1: 4 steps
    r.steps(&two, 4, None, None).await; // another window: 4 steps of its own
    r.steps(&one, 4, None, None).await; // sess-1 again: 8 steps, never restarted
    assert!(until(|| looks() >= 1).await); // its step-6 look ends before the other window's
    r.steps(&two, 4, None, None).await;
    assert!(until(|| looks() >= 2).await);
    r.steps(&one, 4, None, None).await; // 12: the second look is due, and within the share
    assert!(until(|| !r.forks().is_empty()).await);
    assert!(until(|| r.row("sess-1", "pace")["looks"] == json!(1)).await);
    let starts: Vec<Value> = (r.records().into_iter())
        .filter(|record| record["kind"] == "chapter" && record["why"] == "start")
        .map(|record| record["session"].clone())
        .collect();
    assert_eq!(starts, [json!("sess-1"), json!("sess-2")]);
    assert_eq!(r.row("sess-1", "chapter")["session"], json!("sess-1"));
    assert_eq!(r.row("sess-1", "chapter")["steps"], json!(12));
    assert_eq!(r.row("sess-2", "chapter")["session"], json!("sess-2"));
    assert_eq!(r.row("sess-2", "chapter")["steps"], json!(8));
    assert_eq!(r.row("sess-1", "pace")["claude"], num(12. * LOOK));
    assert_eq!(r.row("sess-1", "pace")["looks"], json!(1));
    assert_eq!(r.row("sess-2", "pace")["claude"], num(8. * LOOK));
    assert_eq!(r.row("sess-2", "pace")["looks"], json!(0));
    // Nothing unkeyed for another process to take.
    assert_eq!(r.row(MACHINE, "chapter"), Value::Null);
    assert_eq!(r.row(MACHINE, "pace"), Value::Null);
    // Only the step-6 looks, each in its own session.
    let seen: Vec<(Value, Value)> = (r.of_kind("look").into_iter())
        .map(|record| (record["session"].clone(), record["outcome"].clone()))
        .collect();
    assert_eq!(
        seen,
        [
            (json!("sess-1"), json!("budget")),
            (json!("sess-2"), json!("budget"))
        ]
    );
}

#[tokio::test]
async fn an_overshooting_look_is_owed_the_next_looks_are_refused_until_claude_has_spent() {
    let big = json!({ "input_tokens": 900, "output_tokens": 100,
        "cache_creation_input_tokens": 0, "cache_read_input_tokens": 5. * LOOK - 1_000. });
    let none = "dream: none".to_string();
    let world = World {
        replies: vec![none.clone(), none],
        fork_usage: vec![big.clone()],
        ..world(true, false)
    };
    let r = dream_rig_in(world, SID);
    let cx = &r.fx.cx;
    let used = tokens_of(&big);
    assert_eq!(used, 5. * LOOK, "a look that costs 5 steps of Claude's");
    // 12 steps: the first look is within the share (1 in 12) by its guess, and costs 5 steps.
    r.steps(cx, 12, None, None).await;
    let none_look = || (r.of_kind("look").into_iter()).find(|look| look["outcome"] == "none");
    assert!(until(|| none_look().is_some()).await);
    assert_eq!(r.forks().len(), 1);
    let pace = r.row(SID, "pace");
    for (field, want) in [
        ("claude", num(12. * LOOK)),
        ("dreamer", num(5. * LOOK)),
        ("looks", json!(1)),
        ("lastLook", num(5. * LOOK)),
    ] {
        assert_eq!(pace[field], want, "{field}");
    }
    let pace = pace_of(cx);
    let first = none_look().unwrap();
    // 205k spent against a 49.2k share
    let want = (5. * LOOK - 1.2 * LOOK).round();
    assert_eq!(first["owed"].as_f64().unwrap().round(), want);
    assert_eq!(owed(&pace).round(), want);
    assert!(!can_afford(&pace, LOOK));
    // The next look is due at 34, and every 6 steps after a refusal.
    let refused = || {
        let looks = r.of_kind("look").into_iter();
        looks
            .filter(|look| look["outcome"] != "none")
            .collect::<Vec<_>>()
    };
    r.steps(cx, 28, None, None).await; // step 40: still over the share
    assert!(until(|| refused().len() >= 3).await);
    assert_eq!(r.forks().len(), 1, "not a second fork");
    assert!(refused().iter().all(|look| look["outcome"] == "budget"));
    assert!(refused().last().unwrap()["owed"].as_f64().unwrap() > 0.);
    let pace = pace_of(cx);
    assert_eq!(pace.claude, 40. * LOOK);
    assert!(owed(&pace) > 0. && !can_afford(&pace, LOOK));
    // Claude spends on: the total and the guess fit again, so the gate opens (the brief holds
    // nothing new: quiet, no fork).
    let mut row = r.row(SID, "pace");
    row["claude"] = num(100. * LOOK);
    put(&r, SID, "pace", row);
    let pace = pace_of(cx);
    assert_eq!(owed(&pace), 0.);
    assert!(can_afford(&pace, LOOK));
    let before = refused().len();
    r.steps(cx, 12, None, None).await;
    let opened = || refused().len() > before && refused().last().unwrap()["outcome"] != "budget";
    assert!(until(opened).await);
    let last = refused().pop().unwrap();
    assert_eq!(
        (last["outcome"].clone(), last["owed"].clone()),
        (json!("quiet"), json!(0))
    );
}
