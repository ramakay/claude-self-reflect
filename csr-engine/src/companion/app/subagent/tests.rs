//! The subagent feature's tests: the nine of the removed `companion.test.ts`, 1:1 by name,
//! then the ones the transcript fallback adds. The TypeScript ran a compaction through the whole
//! plugin; here the `keep` entry is run on its own, through the relay's chain, on the scripted
//! host. Nothing reads or writes the real HOME: the fallback reads a temp one.

use super::*;
use crate::companion::relay::{
    dispatch::testing::{fixture_in, run},
    host::fake::World,
};
use std::time::Duration;

fn call(id: &str, tool: &str, input: Value, text: Option<&str>) -> Value {
    let mut call = json!({ "tool_use_id": id, "tool": tool, "input": input });
    if let Some(text) = text {
        call["text"] = json!(text);
    }
    call
}

fn message(role: &str, text: &str, uses: Vec<Value>) -> Value {
    json!({ "role": role, "text": text, "toolUses": uses })
}

const BRIEF_OF_THE_AGENT: &str = "Implement section F2.9 in /repo/plugins/csr-companion.\n\
    Work alone in the worktree and commit once.";

fn subagent() -> Vec<Value> {
    let file = |path: &str| json!({ "file_path": path });
    let edit = |path: &str| json!({ "file_path": path, "old_string": "a", "new_string": "b" });
    vec![
        message("user", BRIEF_OF_THE_AGENT, vec![]),
        message(
            "assistant",
            "Reading the handlers first.",
            vec![call(
                "t1",
                "Read",
                file("/repo/hooks/register.tsx"),
                Some("a file that says all 3 passed"),
            )],
        ),
        message(
            "assistant",
            "",
            vec![call(
                "t2",
                "Edit",
                edit("/repo/hooks/register.tsx"),
                Some("ok"),
            )],
        ),
        message(
            "assistant",
            "",
            vec![
                call(
                    "t3",
                    "Write",
                    json!({ "file_path": "/repo/hooks/subagent.ts", "content": "x" }),
                    Some("ok"),
                ),
                call("t4", "Edit", file("/repo/hooks/register.tsx"), Some("ok")),
            ],
        ),
        message(
            "assistant",
            "Running the plugin tests.",
            vec![call(
                "t5",
                "Bash",
                json!({ "command": "claude plugin test" }),
                Some("running\n  ✓ one\n12 passed, 1 failed\ndone"),
            )],
        ),
        message(
            "assistant",
            "",
            vec![call(
                "t6",
                "Bash",
                json!({ "command": "git commit -m x" }),
                None,
            )],
        ),
        json!({ "role": "user", "text": "", "toolUses": [], "toolResults": [{
            "tool_use_id": "t6", "isError": false,
            "text": "[feat/story-map abc1234] feat(plugin): keep a subagent brief\n 2 files changed, 9 insertions(+)",
        }] }),
        message(
            "assistant",
            "Now writing the tests for the second handler.",
            vec![call(
                "t7",
                "Bash",
                json!({ "command": "git status" }),
                Some("clean"),
            )],
        ),
    ]
}

fn subagent_block_text() -> String {
    [
        "CSR COMPACT KEEP — subagent. Keep these verbatim in the summary; they are the subagent's task and state:",
        "Task brief (its first message, verbatim):",
        BRIEF_OF_THE_AGENT,
        "Commits it made:",
        "- [feat/story-map abc1234] feat(plugin): keep a subagent brief",
        "Files it edited (newest 30):",
        "- /repo/hooks/subagent.ts",
        "- /repo/hooks/register.tsx",
        "Its last test outcome:",
        "- 12 passed, 1 failed",
        "In progress (its newest words):",
        "Now writing the tests for the second handler.",
    ]
    .join("\n")
}

/// The `keep` entry on the scripted host, with a HOME that is `home`.
struct Rig {
    table: Table,
    fx: crate::companion::relay::dispatch::testing::Fixture,
}

fn rig_in(world: World, home: Option<PathBuf>) -> Rig {
    let mut table = Table::new();
    register_with(&mut table, Arc::new(move || home.clone()));
    Rig {
        table,
        fx: fixture_in(world, "sess-1"),
    }
}

impl Rig {
    async fn keep(&self, e: Value) -> Reply {
        run(&self.table, "keep", &self.fx.cx, e).await
    }

    fn logged(&self) -> Vec<String> {
        self.fx.host.seen.lock().unwrap().logged.clone()
    }
}

fn instructions(reply: &Reply) -> Option<String> {
    let next = reply.next.as_ref()?;
    next["instructions"].as_str().map(str::to_string)
}

#[tokio::test]
async fn a_subagent_compaction_asks_nothing_of_agent_list_a_list_that_never_settles_holds() {
    let mut world = World::default();
    world.hangs.insert("agent.list".into());
    let rig = rig_in(world, None);
    let e = json!({ "trigger": "auto", "instructions": "keep the plan", "agentId": "sub-1",
        "messages": subagent() });
    let done = tokio::time::timeout(Duration::from_millis(1500), rig.keep(e)).await;
    let reply = done.expect("the compaction was held up");
    let want = format!("keep the plan\n\n{}", subagent_block_text());
    assert_eq!(instructions(&reply).unwrap(), want);
    assert!(rig
        .logged()
        .iter()
        .any(|line| line.contains("subagent sub-1 compacting (auto)")));
    assert!(rig
        .fx
        .host
        .calls()
        .iter()
        .all(|(method, _)| method != "agent.list"));
}
