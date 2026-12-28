use super::*;

fn collected(read: impl FnOnce(Take<'_>) -> Result<()>) -> Vec<PartRow> {
    let mut rows = Vec::new();
    read(&mut |row| {
        rows.push(row);
        Ok(())
    })
    .unwrap();
    rows
}

fn file(name: &str, lines: &[Value]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(&path, text).unwrap();
    (dir, path)
}

fn user(content: Value) -> Value {
    serde_json::json!({"type": "user", "timestamp": "2026-10-01T08:00:00Z", "message": {"role": "user", "content": content}})
}

fn assistant(content: Value) -> Value {
    serde_json::json!({"type": "assistant", "timestamp": "2026-10-01T08:00:05Z", "message": {"role": "assistant", "content": content}})
}

fn short(row: &PartRow) -> (u32, u32, Kind, Role, Turn, &str) {
    (
        row.seq,
        row.block,
        row.kind,
        row.role,
        row.turn,
        row.text.as_str(),
    )
}

#[test]
fn a_claude_message_gives_one_whole_part_for_each_thing_it_holds() {
    let output = "line of a long build log\n".repeat(900);
    let lines = [
        user(serde_json::json!("Why does the walnut door stick?")),
        assistant(serde_json::json!([
            {"type": "thinking", "thinking": "Humidity, perhaps."},
            {"type": "text", "text": "I will look at the frame."},
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "x".repeat(500)}},
        ])),
        user(serde_json::json!([{"type": "tool_result", "tool_use_id": "t1", "content": output}])),
    ];
    let (_dir, path) = file("s.jsonl", &lines);
    let rows = collected(|take| claude(&path, take));
    assert_eq!(
        rows[..3].iter().map(short).collect::<Vec<_>>(),
        [
            (
                0,
                0,
                Kind::Text,
                Role::User,
                Turn::Prompt,
                "Why does the walnut door stick?"
            ),
            (
                1,
                0,
                Kind::Thinking,
                Role::Assistant,
                Turn::None,
                "Humidity, perhaps."
            ),
            (
                1,
                1,
                Kind::Text,
                Role::Assistant,
                Turn::Answer,
                "I will look at the frame."
            ),
        ]
    );
    assert!(rows[3].text.starts_with("[tool_use Bash] {"));
    assert!(rows[3].text.len() > 500, "a call is kept whole");
    assert_eq!(
        (rows[4].kind, rows[4].role),
        (Kind::ToolResult, Role::Other)
    );
    assert!(rows[4]
        .text
        .starts_with("[tool_result Bash] line of a long"));
    assert!(
        rows[4].text.len() >= output.len(),
        "an output is kept whole"
    );
    // The receipt is the start of the message's own line.
    assert_eq!(rows[0].byte, 0);
    assert_eq!(rows[1].byte, lines[0].to_string().len() as u64 + 1);
    assert_eq!(rows[1].byte, rows[3].byte);
}

#[test]
fn what_the_chunks_leave_out_is_left_out_here_too() {
    let key = format!("sk-ant-api03-{}", "a1B2".repeat(24));
    let lines = [
        user(serde_json::json!(format!(
            "my key is {key} and <private>the door code</private> stays here"
        ))),
        assistant(serde_json::json!([
            {"type": "tool_use", "id": "c1", "name": "csr_reflect_on_past", "input": {"query": "walnut"}},
            {"type": "tool_use", "id": "b1", "name": "Bash", "input": {"command": format!("export K={key}")}},
        ])),
        user(
            serde_json::json!([{"type": "tool_result", "tool_use_id": "c1", "content": "an old answer of CSR"}]),
        ),
    ];
    let (_dir, path) = file("s.jsonl", &lines);
    let rows = collected(|take| claude(&path, take));
    let all: String = rows.iter().map(|row| row.text.clone() + "\n").collect();
    for gone in [
        key.as_str(),
        "door code",
        "csr_reflect_on_past",
        "old answer",
    ] {
        assert!(!all.contains(gone), "{gone} is still there: {all}");
    }
    assert!(all.contains("stays here") && all.contains("[private]"));
}

#[test]
fn harness_text_opens_no_exchange_and_an_image_leaves_no_payload() {
    let image = format!("see data:image/png;base64,{} please", "iVBOR".repeat(4000));
    let lines = [
        user(serde_json::json!([
            {"type": "text", "text": "<ide_opened_file>/src/door.rs</ide_opened_file>"},
            {"type": "text", "text": image},
        ])),
        user(serde_json::json!("# AGENTS.md instructions for /w")),
        serde_json::json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "Caveat: a note"}}),
    ];
    let (_dir, path) = file("s.jsonl", &lines);
    let rows = collected(|take| claude(&path, take));
    let turns: Vec<_> = rows.iter().map(|row| (row.role, row.turn)).collect();
    assert_eq!(
        turns,
        [
            (Role::User, Turn::None),
            (Role::User, Turn::Prompt),
            (Role::User, Turn::None),
            (Role::Other, Turn::None),
        ]
    );
    assert_eq!(rows[1].text, "see data:image/png;base64,[elided] please");
}

#[test]
fn a_claude_part_has_the_number_and_receipt_of_its_chunk() {
    let lines = [
        serde_json::json!({"type": "summary", "summary": "doors"}),
        user(serde_json::json!(
            "The walnut door sticks in summer, what now?"
        )),
        serde_json::json!({"type": "system", "content": "noise"}),
        assistant(
            serde_json::json!([{"type": "text", "text": "Plane the latch side by two millimetres."}]),
        ),
    ];
    let (_dir, path) = file("s.jsonl", &lines);
    let rows = collected(|take| claude(&path, take));
    let parsed = import::parse_jsonl_file_with_stats(&path, "p").unwrap();
    let mut events: Vec<(usize, String)> = parsed
        .evidence
        .values()
        .flat_map(|evidence| &evidence.events)
        .map(|event| (event.seq, event.receipt_ref.clone().unwrap()))
        .collect();
    events.sort();
    let parts: Vec<(usize, String)> = rows
        .iter()
        .map(|row| {
            (
                row.seq as usize,
                format!("{}#byte={}", path.display(), row.byte),
            )
        })
        .collect();
    assert_eq!(parts, events);
}

#[test]
fn one_of_csrs_own_agent_transcripts_gives_nothing() {
    let signature = crate::extraction::provenance::AGENT_PROMPT_SIGNATURES[0];
    let (_dir, path) = file(
        "s.jsonl",
        &[
            user(serde_json::json!(format!("{signature} and more"))),
            assistant(serde_json::json!([{"type": "text", "text": "a summary"}])),
        ],
    );
    assert!(collected(|take| claude(&path, take)).is_empty());
}

/// The calls of the parts of a transcript written as `lines` stand.
fn calls(name: &str, lines: &[String], codex_file: bool) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    let rows = if codex_file {
        collected(|take| codex(&path, take))
    } else {
        collected(|take| claude(&path, take))
    };
    rows.into_iter()
        .filter(|row| row.kind == Kind::ToolUse)
        .map(|row| row.text)
        .collect()
}

#[test]
fn a_call_keeps_the_key_order_the_agent_wrote() {
    let input = r#"{"replace_all":false,"file_path":"/a.rs","nested":{"z":1,"a":[{"y":true,"b":null}]},"api_key":"sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}"#;
    let line = format!(
        r#"{{"type":"assistant","timestamp":"2026-10-01T08:00:00Z","message":{{"role":"assistant","content":[{{"type":"text","text":"Editing."}},{{"type":"tool_use","id":"t1","name":"Edit","input":{input}}}]}}}}"#
    );
    let first = calls("s.jsonl", std::slice::from_ref(&line), false);
    let [call] = first.as_slice() else {
        panic!("{first:?}")
    };
    let kept = r#"[tool_use Edit] {"replace_all":false,"file_path":"/a.rs","nested":{"z":1,"a":[{"y":true,"b":null}]},"api_key":"#;
    assert!(call.starts_with(kept), "{call}");
    assert!(!call.contains("AAAAAAAAAAAAAAAAAAAA"), "{call}");
    assert_eq!(first, calls("s.jsonl", std::slice::from_ref(&line), false));
}

#[test]
fn a_codex_script_stands_bare_and_arguments_keep_their_order() {
    let line = |payload: Value| {
        serde_json::json!({"timestamp": "2026-10-01T08:00:00Z", "type": "response_item", "payload": payload}).to_string()
    };
    let lines = [
        serde_json::json!({"timestamp": "2026-10-01T08:00:00Z", "type": "session_meta", "payload": {"id": "abc", "cwd": "/w"}}).to_string(),
        line(serde_json::json!({"type": "custom_tool_call", "name": "exec", "call_id": "a", "input": "text(await tools.run({cmd:\"ls\"}))"})),
        line(serde_json::json!({"type": "function_call", "name": "exec", "call_id": "b", "arguments": "{\"input\": \"text(\\\"hi\\\")\"}"})),
        line(serde_json::json!({"type": "function_call", "name": "shell", "call_id": "c", "arguments": "{\"workdir\":\"/w\",\"cmd\":\"ls\"}"})),
    ];
    assert_eq!(
        calls("rollout-abc.jsonl", &lines, true),
        [
            "[tool_use exec] text(await tools.run({cmd:\"ls\"}))",
            "[tool_use exec] text(\"hi\")",
            "[tool_use shell] {\"workdir\":\"/w\",\"cmd\":\"ls\"}",
        ]
    );
}

#[test]
fn a_codex_rollout_gives_thinking_beside_the_message_it_precedes() {
    let item = |payload: Value| serde_json::json!({"timestamp": "2026-10-01T08:00:00Z", "type": "response_item", "payload": payload});
    let lines = [
        serde_json::json!({"timestamp": "2026-10-01T08:00:00Z", "type": "session_meta", "payload": {"id": "abc", "cwd": "/w"}}),
        item(
            serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Plane the door"}]}),
        ),
        item(
            serde_json::json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": "Which side?"}]}),
        ),
        item(serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": "zzz"})),
        item(
            serde_json::json!({"type": "function_call", "name": "shell", "call_id": "c", "arguments": "{\"cmd\":\"ls\"}"}),
        ),
        item(
            serde_json::json!({"type": "function_call_output", "call_id": "c", "output": "door.rs"}),
        ),
        item(
            serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "The latch side."}]}),
        ),
    ];
    let (_dir, path) = file("rollout-abc.jsonl", &lines);
    let rows = collected(|take| codex(&path, take));
    assert_eq!(
        rows.iter().map(short).collect::<Vec<_>>(),
        [
            (0, 0, Kind::Text, Role::User, Turn::Prompt, "Plane the door"),
            (
                1,
                THINKING_BLOCKS,
                Kind::Thinking,
                Role::Assistant,
                Turn::None,
                "Which side?"
            ),
            (
                1,
                0,
                Kind::ToolUse,
                Role::Assistant,
                Turn::None,
                "[tool_use shell] {\"cmd\":\"ls\"}"
            ),
            (
                2,
                0,
                Kind::ToolResult,
                Role::Other,
                Turn::None,
                "[tool_result shell] door.rs"
            ),
            (
                3,
                0,
                Kind::Text,
                Role::Assistant,
                Turn::Answer,
                "The latch side."
            ),
        ]
    );
    let line = |n: usize| -> u64 {
        let before = lines[..n].iter();
        before.map(|line| line.to_string().len() as u64 + 1).sum()
    };
    let bytes: Vec<u64> = rows.iter().map(|row| row.byte).collect();
    assert_eq!(bytes, [line(1), line(2), line(4), line(5), line(6)]);
}
