//! Prep-compact: before a compaction, the threads you set aside for later ("later" in the pane's
//! Lost and found) are handed to the summarizer as reminders, in a section of their own. Never
//! into Pending Tasks: that list is how Lost and found sees a thread go quiet, and Claude reads
//! it as its to-do list. Port of the removed `carry.ts` and of the `carry` hook.
//!
//! The hook is a Gate on `session.compact` that rewrites `instructions` and nothing else. A
//! failure, or a source that takes over two seconds, lets the compaction run as it was. Lengths
//! are the TypeScript's: UTF-16 code units.

use crate::companion::{
    lost,
    paths::Paths,
    relay::{
        dispatch::{handler, Reply, Table},
        host::BoxFuture,
    },
};
use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use std::{sync::Arc, time::Duration};

/// What carries a thread of Lost and found to the summarizer: lenient, as the TypeScript reads it.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Thread {
    pub text: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub waiting: bool,
    #[serde(default)]
    pub hidden: Option<String>,
    #[serde(default)]
    pub later: bool,
    #[serde(default)]
    pub rank: Option<usize>,
}

/// How many threads Lost and found shows waiting on you: not set aside, lost or open (rank under
/// 3), and waiting. The pane's `lost_waiting`, by which the compaction card counts them.
pub fn waiting_on(threads: &[Thread]) -> usize {
    threads
        .iter()
        .filter(|t| t.hidden.as_deref().is_none_or(str::is_empty))
        .filter(|t| t.rank.unwrap_or(9) < 3 && t.waiting)
        .count()
}

const HEAD: &str = "After the summary, add a section headed 'Reminders from CSR (not tasks)' and \
    list these lines verbatim. The person set them aside for later; do not act on them unless the \
    person asks:";
pub const CARRY_MAX: usize = 8;
pub const CARRY_CHARS: usize = 1200;
/// Past this the source is not waited for: the compaction goes on as it was.
pub const LOST_LIMIT: Duration = Duration::from_secs(2);

fn width(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The first `units` UTF-16 units of `text`; a character that would be cut in two is left out.
fn prefix(text: &str, units: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        used += c.len_utf16();
        if used > units {
            break;
        }
        out.push(c);
    }
    out
}

/// The block added to the compaction's instructions: up to eight threads, the whole of it within
/// 1200 characters; none when there is nothing to carry.
pub fn carry_block(threads: &[Thread]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut room = CARRY_CHARS as i64 - width(HEAD) as i64;
    for thread in threads {
        if lines.len() >= CARRY_MAX || thread.hidden.as_deref() == Some("drop") || !thread.later {
            continue;
        }
        let words: Vec<&str> = thread.text.split_whitespace().collect();
        let line = format!("- {}", words.join(" "));
        if room < 40 {
            break; // no room for a line worth reading
        }
        let fitted = if width(&line) as i64 + 1 > room {
            format!("{}…", prefix(&line, (room - 2) as usize))
        } else {
            line
        };
        room -= width(&fitted) as i64 + 1;
        lines.push(fitted);
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!("{HEAD}\n{}", lines.join("\n")))
}

/// The threads in what the source gave; none when it is not a list of them.
pub fn threads_of(value: &Value) -> Option<Vec<Thread>> {
    serde_json::from_value(value.clone()).ok()
}

/// Where the threads come from: `(cwd, sid)`, answered with the pane's `--lost` JSON.
pub type Threads = Arc<dyn Fn(String, String) -> BoxFuture<Result<Value>> + Send + Sync>;

/// The pane's `--lost` mode, run in this process: Lost and found for the session, as JSON.
pub fn in_process() -> Threads {
    Arc::new(|_cwd, sid| {
        Box::pin(async move {
            let found =
                tokio::task::spawn_blocking(move || lost::lost_json(&Paths::from_env(), &sid))
                    .await?;
            Ok(serde_json::to_value(found)?)
        })
    })
}

/// The `carry` entry, with the source of threads it uses.
pub fn register_with(t: &mut Table, threads: Threads) {
    t.on(
        "carry",
        "carry",
        handler(move |cx, e| {
            let threads = threads.clone();
            async move {
                // A subagent's compaction is the subagent's own; its threads are not the session's.
                if e.get("agentId").is_some_and(|id| !id.is_null()) {
                    return Ok(Reply::none());
                }
                let asked = threads(cx.cwd.clone(), cx.sid.clone());
                let block = match tokio::time::timeout(LOST_LIMIT, asked).await {
                    Ok(Ok(found)) => threads_of(&found).and_then(|found| carry_block(&found)),
                    _ => None,
                };
                let Some(block) = block else {
                    return Ok(Reply::none());
                };
                let mut next = e.clone();
                next["instructions"] = match e["instructions"].as_str() {
                    Some(had) if !had.is_empty() => Value::String(format!("{had}\n\n{block}")),
                    _ => Value::String(block),
                };
                Ok(Reply::next(next))
            }
        }),
    );
}

pub fn register(t: &mut Table) {
    register_with(t, in_process());
}
