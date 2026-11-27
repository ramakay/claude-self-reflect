use serde_json::{json, Value};

const MAX_CALLS: usize = 128;

#[derive(Default)]
pub(super) struct ActiveTools {
    calls: Vec<Call>,
}

struct Call {
    id: String,
    name: String,
    at: f64,
    pending: bool,
}

impl ActiveTools {
    pub(super) fn observe(&mut self, row: &Value, kind: &str, at: Option<f64>) -> bool {
        let message = &row["message"];
        let content = &message["content"];
        match kind {
            "assistant" => {
                if matches!(
                    message["stop_reason"].as_str(),
                    Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal")
                ) {
                    return self.clear();
                }
                let Some(at) = at else { return false };
                let mut changed = false;
                for part in content.as_array().into_iter().flatten() {
                    if part["type"] == "tool_use" {
                        changed |= self.start(&part["id"], &part["name"], at);
                    }
                }
                changed
            }
            "user" | "human" => {
                let mut changed = false;
                let mut has_result = false;
                for part in content.as_array().into_iter().flatten() {
                    if part["type"] == "tool_result" {
                        has_result = true;
                        if let Some(id) = part["tool_use_id"].as_str() {
                            changed |= self.finish(id);
                        }
                    }
                }
                if !has_result && row["isMeta"] != true && is_new_prompt(content) {
                    changed |= self.clear();
                }
                changed
            }
            "attachment" => {
                let attachment = &row["attachment"];
                attachment["type"] == "queued_command"
                    && super::super::truthy(&attachment["humanTurn"])
                    && is_new_prompt(&attachment["prompt"])
                    && self.clear()
            }
            "system" => row["subtype"] == "compact_boundary" && self.clear(),
            _ => false,
        }
    }

    fn start(&mut self, id: &Value, name: &Value, at: f64) -> bool {
        let Some(id) = id.as_str().filter(|id| !id.is_empty() && id.len() <= 256) else {
            return false;
        };
        let Some(name) = name.as_str().filter(|s| safe_tool_name(s)) else {
            return false;
        };
        if self.calls.iter().any(|c| c.id == id) {
            return false;
        }
        if self.calls.len() == MAX_CALLS {
            let oldest_completed = self.calls.iter().position(|call| !call.pending);
            self.calls.remove(oldest_completed.unwrap_or(0));
        }
        self.calls.push(Call {
            id: id.to_owned(),
            name: name.to_owned(),
            at,
            pending: true,
        });
        true
    }

    fn finish(&mut self, id: &str) -> bool {
        let Some(call) = self.calls.iter_mut().find(|c| c.id == id && c.pending) else {
            return false;
        };
        call.pending = false;
        true
    }

    fn clear(&mut self) -> bool {
        let changed = !self.calls.is_empty();
        self.calls.clear();
        changed
    }

    pub(super) fn latest(&self) -> Value {
        self.calls
            .iter()
            .rfind(|c| c.pending)
            .map_or(Value::Null, |c| json!({"name": c.name, "at": c.at}))
    }
}

fn safe_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
}

fn is_new_prompt(content: &Value) -> bool {
    let typed = |text: &str| !text.trim().is_empty() && !text.trim_start().starts_with('<');
    content.as_str().is_some_and(typed)
        || content.as_array().into_iter().flatten().any(|part| {
            matches!(part["type"].as_str(), Some("image" | "document"))
                || (part["type"] == "text" && part["text"].as_str().is_some_and(typed))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companion::paths::Paths;
    use crate::companion::session::Session;

    const T0: &str = "2026-11-27T20:00:00Z";
    const T1: &str = "2026-11-27T20:00:01Z";

    fn read(session: &mut Session, row: Value) {
        session.read_line(row.to_string().as_bytes());
    }

    fn calls(at: &str, sidechain: bool, parts: Value) -> Value {
        json!({"type":"assistant", "timestamp":at, "isSidechain":sidechain,
            "message":{"content":parts}})
    }

    fn result(id: &str, sidechain: bool) -> Value {
        json!({"type":"user", "timestamp":T1, "isSidechain":sidechain,
            "message":{"content":[{"type":"tool_result","tool_use_id":id,"content":"result"}]}})
    }

    #[test]
    fn latest_pending_tool_survives_out_of_order_results_and_duplicate_calls() {
        let mut session = Session::new("s");
        let first = calls(
            T0,
            false,
            json!([
                {"type":"tool_use","id":"one","name":"Read"},
                {"type":"tool_use","id":"two","name":"mcp__source__query"}
            ]),
        );
        read(&mut session, first.clone());
        assert_eq!(session.data["active_tool"]["name"], "mcp__source__query");
        read(&mut session, result("two", false));
        assert_eq!(
            session.data["active_tool"],
            json!({"name":"Read","at":crate::companion::paths::epoch(T0)})
        );
        read(&mut session, first);
        assert_eq!(session.data["active_tool"]["name"], "Read");
        read(&mut session, result("unknown", false));
        assert_eq!(session.data["active_tool"]["name"], "Read");
        read(&mut session, result("one", false));
        assert!(session.data["active_tool"].is_null());
    }

    #[test]
    fn sidechains_and_unsafe_names_do_not_affect_main_tool_and_turn_boundaries_clear_it() {
        let mut session = Session::new("s");
        read(
            &mut session,
            calls(
                T0,
                false,
                json!([
                    {"type":"tool_use","id":"one","name":"Bash"},
                    {"type":"tool_use","id":"unsafe","name":"Whatever\u{001b}[0m"}
                ]),
            ),
        );
        read(
            &mut session,
            calls(
                T1,
                true,
                json!([
                    {"type":"tool_use","id":"side","name":"Agent"}
                ]),
            ),
        );
        read(&mut session, result("one", true));
        assert_eq!(session.data["active_tool"]["name"], "Bash");
        read(
            &mut session,
            json!({"type":"user", "isMeta":true,
            "message":{"content":"injected note"}}),
        );
        assert_eq!(session.data["active_tool"]["name"], "Bash");
        read(
            &mut session,
            json!({"type":"user", "timestamp":T1,
            "message":{"content":"New prompt"}}),
        );
        assert!(session.data["active_tool"].is_null());
        read(
            &mut session,
            calls(
                T1,
                false,
                json!([
                    {"type":"tool_use","id":"one","name":"Write"}
                ]),
            ),
        );
        assert_eq!(session.data["active_tool"]["name"], "Write");
        read(
            &mut session,
            json!({"type":"assistant", "timestamp":T1,
            "message":{"stop_reason":"end_turn"}}),
        );
        assert!(session.data["active_tool"].is_null());
    }

    #[test]
    fn transcript_rotation_clears_missing_tool_calls() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().into());
        let path = dir.path().join("s.jsonl");
        let call = calls(
            T0,
            false,
            json!([{"type":"tool_use","id":"one","name":"Read"}]),
        );
        std::fs::write(&path, format!("{call}\n")).unwrap();
        let mut session = Session::new("s");
        session.path = Some(path.clone());
        session.read_transcript(&paths);
        assert_eq!(session.data["active_tool"]["name"], "Read");
        let rotated = dir.path().join("rotated.jsonl");
        std::fs::write(&rotated, "{}\n").unwrap();
        std::fs::rename(rotated, path).unwrap();
        session.read_transcript(&paths);
        assert!(session.data["active_tool"].is_null());
    }
}
