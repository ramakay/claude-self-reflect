//! Structured Codex rollout events. The older tool-call adapter is in codex.rs.
use super::extract_message_text;
use crate::bridge::{
    claude::relative_to_worktree,
    item::{truncate_utf8, BodyKind, ItemKind, Origin, Trust, TurnToolBrief},
    sanitize::SanitizeError,
    store::{BridgeStore, PublishRequest},
    MAX_BODY_BYTES,
};
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    fmt::Write,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

use crate::hooks::post_tool_use::confirmed_edits::{self, After, EditCall};

/// Join the hook result against the exact completed patch. Requests and room
/// history are insufficient evidence that the file was written.
pub(super) fn record_hook_edit(keep: &Path, input: &super::CodexHookInput) -> Result<()> {
    let (Some(session), Some(turn), Some(call), Some(cwd), Some(transcript)) = (
        input.session_id.as_deref(),
        input.turn_id.as_deref(),
        input.tool_use_id.as_deref(),
        input.cwd.as_deref(),
        input.transcript_path.as_deref(),
    ) else {
        return Ok(());
    };
    if input.tool_name.as_deref() != Some("apply_patch")
        || ![session, turn, call]
            .into_iter()
            .all(|id| !id.trim().is_empty() && id.len() <= 256)
        || !input
            .tool_input
            .as_ref()
            .and_then(|args| args["command"].as_str())
            .is_some_and(|patch| patch.trim_start().starts_with("*** Begin Patch"))
        || !input
            .tool_response
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|result| {
                result.lines().next() == Some("Exit code: 0")
                    && result
                        .lines()
                        .any(|line| line == "Success. Updated the following files:")
            })
    {
        return Ok(());
    }
    let Some(home) = dirs::home_dir() else {
        return Ok(());
    };
    let codex_home = crate::hooks::install_codex::codex_home(&home);
    let path = Path::new(transcript);
    if !path.is_absolute()
        || !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with("rollout-")
                    && name.strip_suffix(".jsonl").is_some_and(|stem| {
                        stem.strip_suffix(session)
                            .is_some_and(|prefix| prefix.ends_with('-'))
                    })
            })
    {
        return Ok(());
    }
    use crate::codemap::identity::resolve_safe;
    let (Ok(sessions), Ok(path)) = (
        resolve_safe(&codex_home.join("sessions"), Some(&home)),
        resolve_safe(path, Some(&home)),
    ) else {
        return Ok(());
    };
    if !path.starts_with(sessions) || !path.is_file() {
        return Ok(());
    }
    let Some(completion) = completed_patch(&path, session, turn, call)? else {
        return Ok(());
    };
    let Some(changes) = completion["item"]["changes"].as_object() else {
        return Ok(());
    };
    let mut edits = Vec::new();
    for (path, change) in changes {
        match change["type"].as_str() {
            Some("add") => {
                if let Some(content) = change["content"].as_str() {
                    edits.push((path.as_str(), After::Exact(content)));
                }
            }
            Some("delete") => edits.push((path.as_str(), After::Missing)),
            Some("update") => {
                let diff = change["unified_diff"].as_str();
                if let Some(destination) = change["move_path"].as_str() {
                    edits.push((path.as_str(), After::Missing));
                    let after = diff
                        .filter(|d| !d.is_empty())
                        .map_or(After::Present, After::UnifiedDiff);
                    edits.push((destination, after));
                } else if let Some(diff) = diff {
                    edits.push((path.as_str(), After::UnifiedDiff(diff)));
                }
            }
            _ => {}
        }
    }
    let completed_by = completion["completed_at_ms"].as_u64().and_then(|ms| {
        // The rollout timestamp truncates sub-millisecond precision.
        UNIX_EPOCH.checked_add(Duration::from_millis(ms.saturating_add(1)))
    });
    confirmed_edits::record(
        keep,
        cwd,
        EditCall {
            vendor: "codex",
            session,
            turn,
            id: call,
            completed_by,
        },
        edits,
    )
}

fn completed_patch(path: &Path, session: &str, turn: &str, call: &str) -> Result<Option<Value>> {
    // The hook runs at tool completion. Bound the read even in a long
    // session and skip a partial first record if the file exceeded the cap.
    const TAIL_BYTES: u64 = 4 * 1024 * 1024;
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
    let mut lines = bytes.split(|byte| *byte == b'\n');
    if start > 0 {
        lines.next();
    }
    for line in lines.rev() {
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let payload = &record["payload"];
        let item = &payload["item"];
        if record["type"] == "event_msg"
            && payload["type"] == "item_completed"
            && payload["thread_id"].as_str() == Some(session)
            && payload["turn_id"].as_str() == Some(turn)
            && item["type"] == "FileChange"
            && item["id"].as_str() == Some(call)
        {
            return Ok((item["status"] == "completed").then(|| payload.clone()));
        }
    }
    Ok(None)
}

/// Tagged response items can include harness-supplied user-role instructions. The
/// UserMessage completion contains exactly the accepted input and carries its turn id.
/// Historical rollouts without content provenance only have the response item.
pub(super) fn user_prompt(record: &Value) -> Option<String> {
    extract_message_text(user_prompt_content(record)?)
}

fn user_prompt_content(record: &Value) -> Option<&Value> {
    let p = &record["payload"];
    if record["type"] == "event_msg"
        && p["type"] == "item_completed"
        && p["item"]["type"] == "UserMessage"
    {
        return p["item"].get("content");
    }
    if record["type"] == "response_item"
        && p["type"] == "message"
        && p["role"] == "user"
        && p["internal_chat_message_metadata_passthrough"]["content_item_kinds"].is_null()
    {
        return p.get("content");
    }
    None
}

/// Code-mode rollouts emit completed file changes as well as patch requests. Only older CLIs
/// need the request-side capture, which cannot tell whether a patch was actually applied.
pub(super) fn has_completed_edits(version: &Value) -> bool {
    let Some(version) = version.as_str() else {
        return false;
    };
    let mut fields = version.split('.');
    let major = fields.next().and_then(|part| part.parse::<u32>().ok());
    let minor = fields.next().and_then(|part| part.parse::<u32>().ok());
    matches!((major, minor), (Some(0), Some(170..)) | (Some(1..), _))
}

fn timestamp(record: &Value, now: f64) -> f64 {
    record["timestamp"]
        .as_str()
        .and_then(crate::companion::paths::epoch)
        .unwrap_or(now)
}

fn sanitized<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.downcast_ref::<SanitizeError>().is_some() => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) struct Room<'a> {
    store: &'a BridgeStore,
    keep: &'a Path,
    room: &'a str,
    origin: &'a Origin,
    now: f64,
    has_peer: bool,
    /// Edits are told without a peer too: one came, and git was late for its room.
    peer_came: bool,
    /// A helper thread's id and its `data.agent` tag. Its edits are the parent's items.
    agent: Option<(&'a str, Value)>,
}

impl<'a> Room<'a> {
    pub(super) fn new(
        store: &'a BridgeStore,
        keep: &'a Path,
        room: &'a str,
        origin: &'a Origin,
        now: f64,
        has_peer: bool,
    ) -> Self {
        Self {
            store,
            keep,
            room,
            origin,
            now,
            has_peer,
            peer_came: false,
            agent: None,
        }
    }

    pub(super) fn peer_came(mut self, came: bool) -> Self {
        self.peer_came = came;
        self
    }

    /// Publish this room's edits for helper thread `id`, tagged `data.agent = tag`, with an event
    /// key that holds the helper id and no turn link (the turn is the helper's, not the parent's).
    pub(super) fn for_agent(mut self, id: &'a str, tag: Value) -> Self {
        self.agent = Some((id, tag));
        self
    }

    pub(super) fn prompt(&self, text: &str, record: &Value, turn: Option<&str>) -> Result<bool> {
        // The prompt follows task_started and has no turn ID of its own. These lines can land
        // in different tail passes, so recover the active turn from the store.
        let found = if turn.is_none() {
            self.store.open_turn_key(self.room, &self.origin.session)?
        } else {
            None
        };
        if let Some(turn) = turn.or(found.as_deref()) {
            let raw_prompt = user_prompt_content(record).and_then(|content| {
                content.as_str().or_else(|| {
                    let [part] = content.as_array()?.as_slice() else {
                        return None;
                    };
                    part["text"].as_str()
                })
            });
            let at = timestamp(record, self.now);
            if crate::bridge::herdr_wake::matches_turn(
                self.store,
                self.room,
                self.origin,
                crate::bridge::herdr_wake::Observation::Rollout(turn),
                raw_prompt,
                at,
            ) {
                return Ok(false);
            }
            sanitized(
                self.store
                    .begin_turn(self.room, self.origin, turn, Some(text), at),
            )?;
        }
        Ok(true)
    }

    pub(super) fn tool(&self, record: &Value, turn: Option<&str>) -> Result<()> {
        let payload = &record["payload"];
        let Some(call_id) = payload["call_id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)
        else {
            return Ok(());
        };
        let name = match payload["type"].as_str() {
            Some("custom_tool_call" | "function_call") => {
                let Some(name) = payload["name"].as_str() else {
                    return Ok(());
                };
                Some(name)
            }
            Some("custom_tool_call_output" | "function_call_output") => None,
            _ => return Ok(()),
        };
        sanitized(self.store.record_codex_tool(
            self.room,
            &self.origin.session,
            turn,
            call_id,
            name,
            timestamp(record, self.now),
        ))?;
        Ok(())
    }

    pub(super) fn capture(
        &self,
        record: &Value,
        files: &mut Vec<String>,
        tools: &mut Vec<TurnToolBrief>,
    ) -> Result<usize> {
        let payload = &record["payload"];
        let Some(turn) = payload["turn_id"].as_str().filter(|id| !id.is_empty()) else {
            // Historical task_complete records without IDs still use the transcript adapter.
            return Ok(0);
        };
        let at = timestamp(record, self.now);
        match payload["type"].as_str() {
            Some("task_started") => {
                let at = payload["started_at"].as_f64().unwrap_or(at);
                sanitized(
                    self.store
                        .begin_turn(self.room, self.origin, turn, None, at),
                )?;
            }
            Some("task_complete") => {
                let at = payload["completed_at"].as_f64().unwrap_or(at);
                let created = if let Some(reply) = payload["last_agent_message"]
                    .as_str()
                    .filter(|_| self.has_peer)
                {
                    sanitized(self.store.record_turn_reply_at(
                        self.room,
                        self.origin,
                        turn,
                        reply,
                        at,
                        self.now,
                    ))?
                    .unwrap_or_default()
                } else {
                    false
                };
                self.store
                    .finish_turn(self.room, self.origin, turn, None, at)?;
                return Ok(usize::from(created));
            }
            Some("turn_aborted") => {
                self.store
                    .finish_turn(self.room, self.origin, turn, None, at)?;
            }
            Some("item_completed") => {
                let at = payload["completed_at_ms"]
                    .as_f64()
                    .map_or(at, |ms| ms / 1000.);
                let item = &payload["item"];
                match item["type"].as_str() {
                    Some("AgentMessage") if self.has_peer && item["phase"] != "commentary" => {
                        if let Some(reply) = extract_message_text(&item["content"]) {
                            let created = sanitized(self.store.record_turn_reply_at(
                                self.room,
                                self.origin,
                                turn,
                                &reply,
                                at,
                                self.now,
                            ))?
                            .unwrap_or_default();
                            return Ok(usize::from(created));
                        }
                    }
                    Some("FileChange")
                        if item["status"].as_str().is_none_or(|s| s == "completed") =>
                    {
                        return self.file_changes(item, turn, at, files, tools);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(0)
    }

    pub(super) fn file_changes(
        &self,
        item: &Value,
        turn: &str,
        at: f64,
        files: &mut Vec<String>,
        tools: &mut Vec<TurnToolBrief>,
    ) -> Result<usize> {
        let (Some(id), Some(changes)) = (item["id"].as_str(), item["changes"].as_object()) else {
            return Ok(0);
        };
        let mut touched = Vec::new();
        let mut published = 0;
        for (path, change) in changes {
            let Some(rel) = relative_to_worktree(path, &self.origin.worktree) else {
                continue;
            };
            self.store
                .record_touched_file(&self.origin.session, &rel, at)?;
            if !files.contains(&rel) {
                files.push(rel.clone());
            }
            if self.has_peer || self.peer_came {
                let mut data = json!({"path": rel, "tool": "apply_patch", "type": change["type"]});
                let (event_key, turn) = match &self.agent {
                    Some((agent_id, tag)) => {
                        data["agent"] = tag.clone();
                        (format!("codex:agent:{agent_id}:change:{id}:{rel}"), None)
                    }
                    None => (format!("codex:change:{id}:{rel}"), Some(turn)),
                };
                let req = PublishRequest {
                    room: self.room.into(),
                    origin: self.origin.clone(),
                    kind: ItemKind::FileChanged,
                    summary: format!("Edited {rel}"),
                    data,
                    to: None,
                    body: change_diff(&rel, change).map(|diff| (BodyKind::Diff, diff)),
                    enforce_body_cap: false,
                    trust: Trust::Observed,
                    event_key,
                    caused_by: None,
                    observed_at: at,
                    ttl_secs: None,
                };
                if sanitized(self.store.publish_at(req, Some(self.keep), turn, self.now))?
                    .is_some_and(|outcome| outcome.created)
                {
                    published += 1;
                }
            }
            touched.push(rel);
        }
        if !touched.is_empty() {
            tools.push(TurnToolBrief {
                name: "apply_patch".into(),
                detail: touched.join(", "),
            });
        }
        Ok(published)
    }
}

fn change_diff(path: &str, change: &Value) -> Option<String> {
    if let Some(diff) = change["unified_diff"].as_str() {
        return Some(truncate_utf8(diff, MAX_BODY_BYTES).to_owned());
    }
    // An Add carries the new content in Codex 0.170. Format it as a diff from an empty file.
    let content = change["content"]
        .as_str()
        .filter(|_| change["type"] == "add")?;
    let mut diff = format!(
        "--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
        content.lines().count()
    );
    for line in content.lines() {
        if diff.len() >= MAX_BODY_BYTES {
            break;
        }
        let _ = writeln!(diff, "+{line}");
    }
    Some(truncate_utf8(&diff, MAX_BODY_BYTES).to_owned())
}
