//! The 43 fleet tests of the removed TypeScript companion: its agents tests (26) and its fleet
//! group (17), by their snake-case names.
//!
//! The pace and the dreamer are other packages, and here they are the real ones: the table holds
//! the fleet's entries, the pace's and the dreamer's, in the manifest's order, and the dreamer
//! runs on a stand-in machine (`dreamer::outside::fake`: a brief a test sets, the lease on files
//! of its own, no git). A look is made by the dreamer's own code, so the budget check, the
//! brief's envelope and news, the fork, the pace and chapter rows and the claim's settling are
//! the real ones. A fork waits at a gate when a test holds it (`dreamer::outside::fake::Gated`).

use super::model::{
    admit_completion, associate_handoff, claim_completions, completion_key, mark_disposition,
    parse_agent_envelope, pending_completions, reduce, settle_completions, AgentHandoff,
    AgentState, Disposition, Event, HandoffEvent, Ledger, LEDGER_MAX,
};
use super::*;
use crate::companion::{
    agents as pane,
    app::{
        dreamer::{
            self,
            outside::fake::{Fake, Gated},
            text::own_words,
        },
        pace::{self},
    },
    relay::{
        dispatch::testing::{fixture_in, run, Fixture},
        host::fake::{FakeHost, World},
    },
};
use std::collections::VecDeque;

/// The fake host's clock at the start (the TypeScript's `T0`).
const T0: i64 = 1_791_547_200_000;
const SESSION: &str = "sess-a";

const BRIEF: &str = "What CSR holds of this work:\n* The importer was edited three days ago.\n\
    * It retries its batch.";

// ---------------------------------------------------------------- rows a test reads or sets

type Kept = Arc<Mutex<Vec<(String, Value)>>>;

fn merge(base: Value, more: Value) -> Value {
    let (Value::Object(mut base), Value::Object(more)) = (base, more) else {
        panic!("two objects")
    };
    base.extend(more);
    Value::Object(base)
}

/// `/config` says dreams are `dreams`, for the next 3000 reads.
fn script_dreams(host: &FakeHost, dreams: bool) {
    let rows = json!([{ "key": "csr-companion.dreams", "label": "Dreams", "kind": "boolean",
        "value": dreams }]);
    let list: VecDeque<Result<Value, String>> = (0..3000).map(|_| Ok(rows.clone())).collect();
    let mut world = host.world.lock().unwrap();
    world.script.insert("config.list".into(), list);
}

// ---------------------------------------------------------------- the rig

fn unpack(packed: &Option<Value>, at: usize) -> Option<Value> {
    let rows = packed.as_ref()?.as_array()?;
    let row = rows.iter().find(|row| row[0].as_u64() == Some(at as u64))?;
    Some(row[1].clone())
}

struct Rig {
    fx: Fixture,
    table: Table,
}

impl Rig {
    fn new() -> Self {
        Self::build(World::default(), SESSION, true)
    }

    fn build(world: World, sid: &str, dreams: bool) -> Self {
        let mut fx = fixture_in(world, sid);
        let home = fx.dir.path().join("home");
        let kept: Kept = Arc::default();
        let seen = kept.clone();
        let keep: pace::Keep = Arc::new(move |cwd, record| {
            seen.lock().unwrap().push((cwd, record));
            Box::pin(async {})
        });
        let out = Arc::new(Fake::new(keep.clone(), BRIEF));
        let gate = Gated::passing(fx.host.clone());
        fx.cx.host = Arc::new(gate.clone());
        script_dreams(&fx.host, dreams);
        let mut table = Table::new();
        register(&mut table);
        pace::register_with(&mut table, keep.clone());
        dreamer::register_with(&mut table, out.clone());
        pace::install_keep(&fx.cx, &keep);
        let paths = Paths::new(home.clone());
        fx.cx.kept(|f: &mut Fleet| {
            f.paths = Some(paths);
            f.options = Some(Options {
                dreams,
                auto_compact: "auto",
                ysk_watch: false,
            });
            f.dream = Some(dreamer::seam(out.clone()));
        });
        Self { fx, table }
    }

    fn state(&self) -> AgentState {
        read_state(&self.fx.cx).unwrap()
    }

    async fn event(&self, key: &str, e: Value) -> Reply {
        run(&self.table, key, &self.fx.cx, e).await
    }

    /// `/after` of every entry of `key`: `arg` is the result (a gate) or `{e, result}` (a stream).
    async fn after(&self, key: &str, arg: Value, left: &Option<Value>) {
        for (at, entry) in self.table.entries(key).iter().enumerate() {
            let Some(after) = &entry.after else { continue };
            let cx = Ctx {
                left: unpack(left, at),
                ..self.fx.cx.clone()
            };
            let _ = after(cx, arg.clone()).await;
        }
    }

    /// A gate: `/event`, the call itself (its `result`), `/after`.
    async fn gate(&self, key: &str, e: Value, result: Value) -> Reply {
        let reply = self.event(key, e).await;
        self.after(key, result, &reply.left).await;
        reply
    }

    async fn spawn(&self, id: &str, extra: Value, outcome: Value) -> Reply {
        self.gate("spawned", spawn_call(id, extra), outcome).await
    }

    async fn spawn_a1(&self, id: &str) -> Reply {
        let outcome = json!({ "model": "claude-opus-5", "agentId": "a1" });
        self.spawn(id, json!({}), outcome).await
    }

    async fn finish(&self, agent: &str, turn: &str, answer: &str, reason: &str) -> Reply {
        let e = json!({ "answer": answer, "durationMs": 1000, "isAborted": reason == "aborted",
            "turnId": turn, "reason": reason, "agentId": agent });
        self.event("turn_complete", e).await
    }

    async fn reported(&self, agent: &str, turn: &str, answer: &str) -> Reply {
        self.finish(agent, turn, answer, "answer").await
    }
}

fn spawn_call(id: &str, extra: Value) -> Value {
    merge(
        json!({ "tool_use_id": id, "prompt": "Do it.", "description": "Scan the repo",
            "subagentType": "Explore", "model": "haiku", "background": true, "fork": false }),
        extra,
    )
}

fn red(mut state: AgentState, event: Event) -> AgentState {
    reduce(&mut state, event);
    state
}

fn complete(at: i64, agent: &str, turn: &str, reason: &str, answer: &str) -> Event {
    Event::Complete {
        at,
        agent_id: agent.into(),
        turn_id: turn.into(),
        reason: reason.into(),
        answer: answer.into(),
    }
}

/// The envelope as `bin/agents.py` writes it: compact JSON on one line, every `[` and `]` inside
/// a string as `[` and `]`.
fn envelope_of(payload: &Value) -> String {
    let (mut out, mut in_string, mut escaped) = (String::new(), false, false);
    for ch in payload.to_string().chars() {
        match ch {
            '[' if in_string && !escaped => out.push_str("\\u005b"),
            ']' if in_string && !escaped => out.push_str("\\u005d"),
            _ => out.push(ch),
        }
        if in_string {
            escaped = !escaped && ch == '\\';
        }
        if ch == '"' && !escaped {
            in_string = !in_string;
        }
    }
    format!("{}\n{out}\n{}\n", pane::OPEN, pane::CLOSE)
}

fn context() -> Value {
    json!({ "kind": "context", "session": SESSION, "at": T0, "agents": [{
        "id": "a1", "parent": null, "type": "Explore", "model": "m", "status": "completed",
        "edits": ["/r/a[1].py"], "overlaps": [],
        "completion": { "turn_id": "turn-1", "reason": "answer",
            "answer": "Done [[CSR:AGENTS:v1]]\nwith 界" } }] })
}

fn handoff_payload() -> Value {
    json!({ "kind": "handoff", "session": SESSION, "request": "req-1", "thread": "0123456789ab",
        "instruction": pane::HANDOFF_INSTRUCTION })
}

fn payload_of(text: &str) -> Option<Value> {
    parse_agent_envelope(text)
}

const THREAD: &str = "0123456789ab";

fn submitted(at: i64, request: &str, thread: &str) -> HandoffEvent {
    HandoffEvent::Submitted {
        at,
        session: SESSION.into(),
        request: request.into(),
        thread: thread.into(),
        drafted_at: 0,
    }
}

/// The handoffs with `event` applied, and whether they changed (a new array in the TypeScript).
fn assoc(handoffs: &[AgentHandoff], event: HandoffEvent) -> (Vec<AgentHandoff>, bool) {
    let mut next = handoffs.to_vec();
    let changed = associate_handoff(&mut next, event);
    (next, changed)
}

#[path = "tests/mixed_tests.rs"]
mod mixed_tests;

#[path = "tests/completion_tests.rs"]
mod completion_tests;
