//! What an agent answers to a dream that was sent to it.
//!
//! The agent answers with the bridge call it already has: `csr_bridge_publish`, `kind` "answer",
//! `caused_by` the item it got, and `data` with the dream's id, one verdict, one sentence why and,
//! for "accepted", a receipt. The answer is a row of the dream log (`kind` "verdict"), never a
//! note to the room: other sessions have no use for it.
//!
//! A row says who gave it. It is the agent's opinion and never the person's answer, which stays
//! an `answer` row of its own. "Accepted" is an opinion too: `changed` is true only when the
//! receipt was looked up here, exists, and is no older than the dream.
//!
//! The last row of a dream counts, and the rows before it stay as they were written.
use super::{
    herdr_wake,
    item::{truncate_utf8, BridgeItem, Origin},
    scope::BoundCaller,
    store::{self, BridgeStore},
};
use crate::companion::{dreams, paths};
use crate::process::CommandDeadline;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::{path::Path, process::Command, time::Duration};

/// The sender of a dream. It is no session, so nothing can answer in its name.
pub(crate) const SENDER: &str = "csr-duck-review";
/// The sender of a dream that a press on the classic panel sent to Codex.
pub(crate) const PANE_SENDER: &str = "csr-dream-pane";
pub(crate) const VERDICTS: [&str; 4] =
    ["accepted", "already_done", "not_relevant", "needs_evidence"];
const REASON_BYTES: usize = 300;
const RECEIPT_BYTES: usize = 200;

/// Whether `item` is a dream on its way to an agent. Nothing in it waits for the person, and its
/// summary is written for the agent: [`dream_question`] is what a person reads.
pub(crate) fn is_dream(item: &BridgeItem) -> bool {
    [SENDER, PANE_SENDER].contains(&item.origin.session.as_str())
}

/// The dream's own question, when the item holds it.
pub(crate) fn dream_question(item: &BridgeItem) -> Option<&str> {
    let question = item.data["untrusted_dream"]["question"].as_str()?.trim();
    (!question.is_empty()).then_some(question)
}

/// Whether a published answer is one to a dream: the two fields only such an answer has.
pub(crate) fn is_verdict(kind: &str, data: Option<&Value>) -> bool {
    kind == "answer" && data.is_some_and(|d| d["dream"].is_string() && d["verdict"].is_string())
}

/// The dream item `id`: its room, whom it went to, and its data.
fn sent(db: &BridgeStore, id: &str) -> Option<(String, String, Value)> {
    db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT room, to_session, data FROM bridge_items
             WHERE id = ?1 AND origin_session = ?2 AND to_session IS NOT NULL",
            params![id, SENDER],
            |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)),
        )
        .optional()?)
    })
    .ok()
    .flatten()
    .map(|(room, to, data)| (room, to, serde_json::from_str(&data).unwrap_or_default()))
}

/// Whether a prompt is only the pointer to a dream that CSR itself put in the window. The turn it
/// opens is CSR's errand: it is no prompt of the person's and moves the next dream no nearer.
pub(crate) fn is_errand(keep: &Path, prompt: &str) -> bool {
    let path = store::default_path(keep);
    herdr_wake::wake_id(prompt.trim()).is_some_and(|id| {
        path.is_file()
            && BridgeStore::open_read_only_for_hook(&path).is_ok_and(|db| sent(&db, id).is_some())
    })
}

/// One line, no longer than `most` bytes, with secrets out.
fn line(value: &Value, most: usize) -> String {
    let text = value.as_str().unwrap_or_default();
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = crate::redact::redact_secrets(&one);
    truncate_utf8(&clean, most).trim().to_owned()
}

/// Keep an answer. `Err` is what the agent reads.
pub(crate) fn answer(
    keep: &Path,
    db: &BridgeStore,
    caller: &BoundCaller,
    caused_by: Option<&str>,
    data: &Value,
    now: f64,
) -> Result<Value, String> {
    let Some(item) = caused_by.map(str::trim).filter(|id| !id.is_empty()) else {
        return Err("Put the id of the item that brought the dream in caused_by.".into());
    };
    let Some((room, to, asked)) = sent(db, item) else {
        return Err(format!("{item} brought no dream."));
    };
    let Origin {
        provider,
        session,
        worktree,
    } = &caller.origin;
    if room != caller.room || to != *session {
        return Err("This dream was sent to another session. Only that session answers it.".into());
    }
    let id = data["dream"].as_str().unwrap_or_default().trim();
    if id.is_empty() || asked["dream_id"] != id {
        return Err(format!("{item} did not bring that dream."));
    }
    let verdict = data["verdict"].as_str().unwrap_or_default().trim();
    if !VERDICTS.contains(&verdict) {
        return Err(format!("verdict is one of: {}.", VERDICTS.join(", ")));
    }
    let reason = line(&data["reason"], REASON_BYTES);
    if reason.is_empty() {
        return Err("Say why in one sentence, in reason.".into());
    }
    let paths = paths::Paths {
        keep: keep.to_owned(),
        ..paths::Paths::from_env()
    };
    let log = std::fs::read_to_string(keep.join("dreams.jsonl")).unwrap_or_default();
    let rows: Vec<Value> = log
        .lines()
        .filter(|l| l.contains(id))
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let Some(dream) = dreams::load_dream_log(&rows, "")
        .into_iter()
        .find(|d| d["id"] == id)
    else {
        return Err("That dream is not in the dream log any more.".into());
    };
    let told = data["receipt"]
        .as_str()
        .is_some_and(|r| !r.trim().is_empty());
    let receipt = told.then(|| {
        let said = line(&data["receipt"], RECEIPT_BYTES);
        look_up(
            Path::new(worktree),
            &said,
            dream["at"].as_f64().unwrap_or(now),
        )
    });
    let row = json!({
        "kind": "verdict", "id": id, "session": dream["session"], "repo": dream["repo"],
        "by": provider.as_str(), "verdict": verdict, "reason": reason, "receipt": receipt,
        "item": item, "at": now,
    });
    let same = |old: &Value| {
        ["by", "verdict", "reason", "receipt"]
            .iter()
            .all(|key| old[*key] == row[*key])
    };
    let last = rows
        .iter()
        .rev()
        .find(|r| r["kind"] == "verdict" && r["id"] == id);
    let again = last.is_some_and(same);
    if !again {
        dreams::keep(&paths, &row)
            .map_err(|e| format!("The dream log is busy ({e}). Try again."))?;
    }
    // Answered: nothing of it waits in the inbox.
    let _ = db.with_conn(|c| {
        Ok(c.execute(
            "UPDATE bridge_inbox SET state='acked', acked_at=?3
             WHERE recipient=?1 AND item_id=?2 AND state!='acked'",
            params![session, item, now],
        )?)
    });
    let state = match (&receipt, verdict) {
        (Some(r), _) => r["state"].as_str().unwrap_or("unchecked").to_owned(),
        (None, "accepted") => "none given, so this counts as an opinion, not as a change".into(),
        (None, _) => "none given".into(),
    };
    Ok(json!({"recorded": verdict, "dream": id, "again": again,
        "corrects": (!again).then(|| last.map(|r| r["verdict"].clone())).flatten(),
        "receipt": state}))
}

/// A receipt, looked up: `commit:<id>` and `file:<path>` are, `task:` and `test:` cannot be.
/// `changed`: it is there and no older than the dream, so the dream can have led to it.
fn look_up(worktree: &Path, said: &str, dreamt: f64) -> Value {
    let (kind, value) = match said.split_once(':') {
        Some((kind, value)) if !value.trim().is_empty() => (kind.trim(), value.trim()),
        _ => ("", said),
    };
    let made = match kind {
        "commit" => commit_time(worktree, value),
        "file" => file_time(worktree, value),
        "task" | "test" => {
            return json!({"kind": kind, "value": value, "state": "unchecked", "changed": false})
        }
        _ => return json!({"kind": "other", "value": said, "state": "unchecked", "changed": false}),
    };
    // A commit's time is a whole second.
    let changed = made.is_some_and(|at| at >= dreamt.floor());
    let state = match (made, changed) {
        (None, _) => "missing",
        (_, true) => "found",
        (_, false) => "older than the dream",
    };
    json!({"kind": kind, "value": value, "state": state, "changed": changed})
}

fn commit_time(worktree: &Path, id: &str) -> Option<f64> {
    if !(6..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["show", "-s", "--format=%ct"])
        .arg(format!("{id}^{{commit}}"))
        .output_with_deadline(Duration::from_secs(3))
        .ok()
        .filter(|out| out.status.success())?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// Only a file inside the worktree: a path may not lead out of it.
fn file_time(worktree: &Path, name: &str) -> Option<f64> {
    let root = worktree.canonicalize().ok()?;
    let file = root.join(name).canonicalize().ok()?;
    if !file.starts_with(&root) || file.starts_with(root.join(".git")) {
        return None;
    }
    let meta = file.metadata().ok().filter(std::fs::Metadata::is_file)?;
    let at = meta.modified().ok()?;
    let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(since.as_secs_f64())
}

#[cfg(test)]
#[path = "duck_verdict_tests.rs"]
mod tests;
