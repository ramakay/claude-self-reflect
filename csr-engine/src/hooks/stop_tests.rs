use super::*;

fn dur_timed(row: serde_json::Value, at: &str) -> String {
    let mut row = row;
    row["timestamp"] = serde_json::json!(at);
    row.to_string()
}

fn dur_typed(text: &str, at: &str) -> String {
    dur_timed(
        serde_json::json!({"type": "user", "promptSource": "typed", "message": {"content": text}}),
        at,
    )
}

fn dur_result(text: &str, is_error: bool, at: &str) -> String {
    dur_timed(
        serde_json::json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_x", "content": text, "is_error": is_error}
        ]}}),
        at,
    )
}

/// Assistant tool_use line with an explicit block id and free-form input.
fn assistant_named_tool(name: &str, tool_use_id: &str, input: serde_json::Value) -> String {
    serde_json::json!({
        "type": "assistant",
        "message": {
            "content": [{
                "type": "tool_use",
                "id": tool_use_id,
                "name": name,
                "input": input
            }]
        }
    })
    .to_string()
}

/// User message carrying a tool_result block bound to a tool_use_id.
fn tool_result_bound(tool_use_id: &str, content: &str) -> String {
    serde_json::json!({
        "type": "user",
        "message": {
            "content": [{
                "type": "tool_result",
                "tool_use_id": tool_use_id,
                "content": content
            }]
        }
    })
    .to_string()
}

fn typed_line(text: &str, source: &str) -> String {
    serde_json::json!({
        "type": "user",
        "promptSource": source,
        "message": {"content": text}
    })
    .to_string()
}

fn extract(lines: &[String]) -> Episode {
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    extract_episode(&refs, "6ca2a4d5", "claude-self-reflect")
}

fn assistant_stop_line(text: &str, stop_reason: &str) -> String {
    serde_json::json!({
        "type": "assistant",
        "message": {"content": [{"type": "text", "text": text}], "stop_reason": stop_reason}
    })
    .to_string()
}

// ---- round 4: anchor = the task segment with the most work ----

/// `n` successful non-git Bash calls, as the main session makes them.
fn work(prefix: &str, n: usize) -> Vec<String> {
    (0..n)
        .flat_map(|i| {
            let id = format!("toolu_{prefix}_{i}");
            // A live tool call row: the turn stays open (stop_reason tool_use).
            let mut call: serde_json::Value = serde_json::from_str(&assistant_named_tool(
                "Bash",
                &id,
                serde_json::json!({"command": "ls"}),
            ))
            .unwrap();
            call["message"]["stop_reason"] = serde_json::Value::String("tool_use".into());
            [call.to_string(), tool_result_bound(&id, "ok")]
        })
        .collect()
}

fn segment(prompt: &str, prefix: &str, calls: usize) -> Vec<String> {
    let mut lines = vec![typed_line(prompt, "typed")];
    lines.extend(work(prefix, calls));
    lines.push(assistant_stop_line("Done.", "end_turn"));
    lines
}

#[path = "stop_tests/episode_tests.rs"]
mod episode_tests;

#[path = "stop_tests/astra_under_tests.rs"]
mod astra_under_tests;
