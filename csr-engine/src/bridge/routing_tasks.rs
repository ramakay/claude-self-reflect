use std::collections::HashMap;

use rusqlite::{params, Connection};
use serde_json::Value;

use super::Kind;

pub(crate) const STALE_TASK_SECS: f64 = 72.0 * 3600.0;

#[derive(Debug)]
pub(super) struct Task {
    pub label: String,
    pub kind: Kind,
    pub target: Option<String>,
    pub claude_origin: Option<String>,
    status: String,
    dependencies: Vec<String>,
    last_at: f64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct OpenTasks {
    pub open: Vec<(String, String)>,
    pub older_hidden: usize,
}

fn kind(data: &Value) -> Option<Kind> {
    ["kind", "task_kind", "role"].into_iter().find_map(|key| {
        let kind = Kind::parse(data[key].as_str()?);
        (kind != Kind::Unknown).then_some(kind)
    })
}

fn dependencies(data: &Value) -> Option<Vec<String>> {
    let after = data.get("after");
    let dependencies = data.get("depends_on");
    if after.is_none() && dependencies.is_none() {
        return None;
    }
    Some(
        after
            .and_then(Value::as_str)
            .into_iter()
            .chain(
                dependencies
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .map(str::trim)
            .filter(|dependency| !dependency.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

fn completed(status: &str) -> bool {
    matches!(
        status,
        "accept"
            | "accepted"
            | "complete"
            | "completed"
            | "done"
            | "drop"
            | "dropped"
            | "installed"
            | "merged"
            | "shipped"
            | "verified"
    )
}

#[derive(Default)]
struct Queue {
    tasks: Vec<Task>,
    by_ref: HashMap<String, usize>,
}

impl Queue {
    fn record(
        &mut self,
        id: &str,
        origin: Option<String>,
        target: Option<String>,
        caused_by: Option<&str>,
        observed_at: f64,
        data: Value,
    ) {
        let label = data["task"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let status_opt = data["status"]
            .as_str()
            .or_else(|| data["verb"].as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !matches!(s.as_str(), "" | "raise" | "flag"));
        let thread = data["thread"].as_str().filter(|s| !s.is_empty());
        let existing = thread
            .and_then(|root| self.by_ref.get(root))
            .or_else(|| caused_by.and_then(|parent| self.by_ref.get(parent)))
            .or_else(|| label.and_then(|lbl| self.by_ref.get(lbl)))
            .copied();
        let index = match (existing, label, &status_opt) {
            (Some(idx), _, _) => idx,
            (None, Some(lbl), Some(_)) => {
                self.tasks.push(Task {
                    label: lbl.to_owned(),
                    kind: if lbl == "E2E1" {
                        Kind::Build
                    } else {
                        Kind::Unknown
                    },
                    target: None,
                    claude_origin: origin,
                    status: String::new(),
                    dependencies: vec![],
                    last_at: observed_at,
                });
                self.tasks.len() - 1
            }
            _ => return,
        };
        self.by_ref.insert(id.to_owned(), index);
        if let Some(lbl) = label {
            self.by_ref.insert(lbl.to_owned(), index);
        }
        if let Some(thread) = thread {
            self.by_ref.insert(thread.to_owned(), index);
        }
        let task = &mut self.tasks[index];
        task.last_at = task.last_at.max(observed_at);
        if let Some(status) = status_opt {
            task.status = status;
        }
        if let Some(kind) = kind(&data) {
            task.kind = kind;
        }
        if let Some(dependencies) = dependencies(&data) {
            task.dependencies = dependencies;
        }
        if target.is_some() {
            task.target = target;
        }
    }

    fn record_thread_activity(
        &mut self,
        id: &str,
        caused_by: Option<&str>,
        observed_at: f64,
        data: &Value,
    ) {
        let thread = data["thread"].as_str().filter(|s| !s.is_empty());
        let Some(index) = thread
            .and_then(|root| self.by_ref.get(root))
            .or_else(|| caused_by.and_then(|parent| self.by_ref.get(parent)))
            .copied()
        else {
            return;
        };
        self.by_ref.insert(id.to_owned(), index);
        if let Some(thread) = thread {
            self.by_ref.insert(thread.to_owned(), index);
        }
        let task = &mut self.tasks[index];
        task.last_at = task.last_at.max(observed_at);
        if let Some(status) = data["status"].as_str().or_else(|| data["verb"].as_str()) {
            let status = status.trim().to_ascii_lowercase();
            if completed(&status) {
                task.status = status;
            }
        }
    }

    fn next(self) -> (Option<Task>, bool) {
        let queued = self.tasks.iter().any(|task| task.status == "queued");
        let index = self.tasks.iter().position(|task| {
            task.status == "queued"
                && task.dependencies.iter().all(|dependency| {
                    self.by_ref
                        .get(dependency)
                        .is_some_and(|&index| completed(&self.tasks[index].status))
                })
        });
        (index.and_then(|i| self.tasks.into_iter().nth(i)), queued)
    }
}

pub(super) fn oldest(
    conn: &Connection,
    room: &str,
    viewer: &str,
    now: f64,
) -> anyhow::Result<(Option<Task>, bool)> {
    let mut stmt = conn.prepare(
        "SELECT id, origin_session, origin_provider, to_session, caused_by, observed_at, data
         FROM bridge_items
         WHERE room = ?1 AND kind = 'task' AND expires_at > ?2
           AND (to_session IS NULL OR (?3 != '' AND (to_session = ?3 OR origin_session = ?3)))
         ORDER BY seq",
    )?;
    let mut rows = stmt.query(params![room, now, viewer])?;
    let mut queue = Queue::default();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let provider: String = row.get(2)?;
        let origin = if provider == "claude" {
            Some(row.get(1)?)
        } else {
            None
        };
        let target = row.get(3)?;
        let caused_by: Option<String> = row.get(4)?;
        let observed_at: f64 = row.get(5)?;
        let raw: String = row.get(6)?;
        queue.record(
            &id,
            origin,
            target,
            caused_by.as_deref(),
            observed_at,
            serde_json::from_str(&raw)?,
        );
    }
    Ok(queue.next())
}

/// The room's open tasks for the room brief: the newest status per task, newest task first,
/// skipping every status `completed` matches and hiding tasks whose newest thread item is older
/// than 72 hours.
pub(crate) fn open_tasks(conn: &Connection, room: &str, now: f64) -> anyhow::Result<OpenTasks> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, data, caused_by, observed_at FROM bridge_items
         WHERE room = ?1 AND expires_at > ?2 AND kind != 'turn'
         ORDER BY seq",
    )?;
    let mut rows = stmt.query(params![room, now])?;
    let mut queue = Queue::default();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let kind_str: String = row.get(1)?;
        let raw: String = row.get(2)?;
        let caused_by: Option<String> = row.get(3)?;
        let observed_at: f64 = row.get(4)?;
        if let Ok(data) = serde_json::from_str(&raw) {
            if kind_str == "task" {
                queue.record(&id, None, None, caused_by.as_deref(), observed_at, data);
            } else {
                queue.record_thread_activity(&id, caused_by.as_deref(), observed_at, &data);
            }
        }
    }
    let mut open = Vec::new();
    let mut older_hidden = 0usize;
    for t in queue.tasks.into_iter().rev() {
        if completed(&t.status) {
            continue;
        }
        if now - t.last_at > STALE_TASK_SECS {
            older_hidden += 1;
        } else {
            open.push((t.label, t.status));
        }
    }
    Ok(OpenTasks { open, older_hidden })
}

/// Count open tasks visible to `viewer` (unaddressed, addressed to `viewer`, or authored by
/// `viewer`), filtering row visibility before folding task history so private items cannot
/// disclose labels or alter completion status. Returns 0 when `viewer` has left or is muted.
pub(crate) fn visible_open_task_count(
    store: &crate::bridge::store::BridgeStore,
    room: &str,
    viewer: &str,
    now: f64,
) -> anyhow::Result<usize> {
    store.with_conn(|conn| {
        let active: bool = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM bridge_sessions
                WHERE session = ?1 AND room = ?2
                  AND left_at IS NULL
                  AND (muted_until IS NULL OR muted_until <= ?3)
            )",
            params![viewer, room, now],
            |r| r.get(0),
        )?;
        if !active {
            return Ok(0);
        }
        let mut stmt = conn.prepare(
            "SELECT id, data, caused_by, observed_at FROM bridge_items
             WHERE room = ?1 AND kind = 'task' AND expires_at > ?2
               AND (to_session IS NULL OR to_session = ?3 OR origin_session = ?3)
             ORDER BY seq",
        )?;
        let mut rows = stmt.query(params![room, now, viewer])?;
        let mut queue = Queue::default();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let caused_by: Option<String> = row.get(2)?;
            let observed_at: f64 = row.get(3)?;
            if let Ok(data) = serde_json::from_str(&raw) {
                queue.record(&id, None, None, caused_by.as_deref(), observed_at, data);
            }
        }
        Ok(queue
            .tasks
            .into_iter()
            .filter(|t| !completed(&t.status))
            .count())
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn queued_tasks_use_root_order_latest_status_and_completed_dependencies() {
        let queue = |dependency_status, old_status| {
            let mut queue = Queue::default();
            for (id, data) in [
                (
                    "first",
                    json!({"task": "E2E1", "status": "queued", "after": "BRX2", "depends_on": ["ops-root"]}),
                ),
                (
                    "second",
                    json!({"task": "Second", "status": "queued", "kind": "review"}),
                ),
                ("brx-root", json!({"task": "BRX2", "status": "installed"})),
                ("ops-root", json!({"task": "OPS1", "status": "done"})),
                (
                    "ops-review",
                    json!({"thread": "ops-root", "task": "OPS1", "status": dependency_status}),
                ),
                (
                    "first-update",
                    json!({"thread": "first", "task": "E2E1", "status": old_status}),
                ),
            ] {
                queue.record(id, None, None, None, 0.0, data);
            }
            queue
        };
        let (next, queued) = queue("verified", "queued").next();
        assert!(queued);
        let next = next.unwrap();
        assert_eq!((next.label.as_str(), next.kind), ("E2E1", Kind::Build));
        assert_eq!(queue("blocked", "queued").next().0.unwrap().label, "Second");
        assert_eq!(queue("verified", "done").next().0.unwrap().label, "Second");
    }

    #[test]
    fn an_unknown_dependency_keeps_a_nonempty_queue_waiting() {
        let mut queue = Queue::default();
        queue.record(
            "first",
            None,
            None,
            None,
            0.0,
            json!({"task": "Waiting", "status": "queued", "after": "unknown"}),
        );
        assert!(matches!(queue.next(), (None, true)));
    }
}
