//! The compactor of any session, as a panel shows it and presses it: Claude's
//! ([`claude_compact`]) and Codex's ([`codex_compact`]) in one shape. agy has none.

use super::{claude_compact, codex_compact, paths, paths::Paths};
use crate::bridge::item::Provider;
use serde_json::{json, Value};

/// What came of a press, as the session's own compactor said it. Never a guess: a cancel is
/// `Cancelled` only when it was first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Did {
    /// Nothing is compacted; the compactor waits for more context.
    Cancelled,
    /// The compaction had started.
    Late,
    /// It compacts.
    Now,
    /// The setting is written.
    Set,
    /// There was nothing to cancel or to compact any more.
    Nothing,
    /// It did not happen, and why.
    Failed(String),
}

/// `codex_compact::view`'s shape, with the vendor in it; null for a session with no compactor.
pub fn view(paths: &Paths, sid: &str, now: f64) -> Value {
    let (vendor, mut view) = match paths::vendor_session(sid) {
        Some((Provider::Codex, _)) => ("Codex", codex_compact::view(paths, sid, now)),
        Some(_) => return Value::Null,
        None => ("Claude", claude_compact::view(paths, sid, now)),
    };
    if view.is_object() {
        view["vendor"] = json!(vendor);
        view["sid"] = json!(sid);
    }
    view
}

/// `id`: `now`, `cancel`, or a setting: `auto`, `ask`, `off`.
pub fn press(paths: &Paths, sid: &str, id: &str) -> Did {
    match paths::vendor_session(sid) {
        Some((Provider::Codex, _)) => codex_compact::press(paths, sid, id)
            .unwrap_or_else(|_| Did::Failed("Could not do that. Try again.".into())),
        Some(_) => Did::Nothing,
        None => claude_compact::press(paths, sid, id),
    }
}
