use std::collections::HashMap;

use rusqlite::{params, Connection};
use serde_json::Value;

use super::Kind;

#[derive(Debug)]
pub(super) struct Task {
    pub label: String,
    pub kind: Kind,
    pub target: Option<String>,
    pub claude_origin: Option<String>,
    status: String,
    dependencies: Vec<String>,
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
            | "installed"
            | "merged"
            | "verified"
    )
}

#[derive(Default)]
struct Queue {
    tasks: Vec<Task>,
    by_ref: HashMap<String, usize>,
}

impl Queue {
    fn record(&mut self, id: &str, origin: Option<String>, target: Option<String>, data: Value) {
        let Some(label) = data["task"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let Some(status) = data["status"].as_str().or_else(|| data["verb"].as_str()) else {
            return;
        };
        let status = status.trim().to_ascii_lowercase();
        if matches!(status.as_str(), "" | "raise" | "flag") {
            return;
        }
        let thread = data["thread"].as_str().filter(|s| !s.is_empty());
        let existing = thread
            .and_then(|root| self.by_ref.get(root))
            .or_else(|| self.by_ref.get(label))
            .copied();
        let index = existing.unwrap_or_else(|| {
            self.tasks.push(Task {
                label: label.to_owned(),
                kind: if label == "E2E1" {
                    Kind::Build
                } else {
                    Kind::Unknown
                },
                target: None,
                claude_origin: origin,
                status: String::new(),
                dependencies: vec![],
            });
            self.tasks.len() - 1
        });
        self.by_ref.insert(id.to_owned(), index);
        self.by_ref.insert(label.to_owned(), index);
        if let Some(thread) = thread {
            self.by_ref.insert(thread.to_owned(), index);
        }
        let task = &mut self.tasks[index];
        task.status = status;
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
        "SELECT id, origin_session, origin_provider, to_session, data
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
        let raw: String = row.get(4)?;
        queue.record(&id, origin, target, serde_json::from_str(&raw)?);
    }
    Ok(queue.next())
}

/// The room's open tasks for the room brief (NEWSESSION1): the newest status per task, newest
/// task first, skipping every status `completed` matches. Label and status, as recorded.
pub(crate) fn open_tasks(
    conn: &Connection,
    room: &str,
    now: f64,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, data FROM bridge_items
         WHERE room = ?1 AND kind = 'task' AND expires_at > ?2
         ORDER BY seq",
    )?;
    let mut rows = stmt.query(params![room, now])?;
    let mut queue = Queue::default();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let raw: String = row.get(1)?;
        if let Ok(data) = serde_json::from_str(&raw) {
            queue.record(&id, None, None, data);
        }
    }
    Ok(queue
        .tasks
        .into_iter()
        .rev()
        .filter(|t| !completed(&t.status))
        .map(|t| (t.label, t.status))
        .collect())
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
            "SELECT id, data FROM bridge_items
             WHERE room = ?1 AND kind = 'task' AND expires_at > ?2
               AND (to_session IS NULL OR to_session = ?3 OR origin_session = ?3)
             ORDER BY seq",
        )?;
        let mut rows = stmt.query(params![room, now, viewer])?;
        let mut queue = Queue::default();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let raw: String = row.get(1)?;
            if let Ok(data) = serde_json::from_str(&raw) {
                queue.record(&id, None, None, data);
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
                queue.record(id, None, None, data);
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
            json!({"task": "Waiting", "status": "queued", "after": "unknown"}),
        );
        assert!(matches!(queue.next(), (None, true)));
    }
}
