use std::collections::HashMap;

use rusqlite::{params, Connection};
use serde_json::Value;

use super::Kind;

pub(crate) const STALE_TASK_SECS: f64 = 72.0 * 3600.0;

#[derive(Debug)]
pub(super) struct Task {
    pub root_item: String,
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
    let kind = ["kind", "task_kind", "role"].into_iter().find_map(|key| {
        let kind = Kind::parse(data[key].as_str()?);
        (kind != Kind::Unknown).then_some(kind)
    });
    if kind == Some(Kind::Build)
        && (data["architecture"] == true
            || ["task_kind", "role"].into_iter().any(|key| {
                data[key]
                    .as_str()
                    .is_some_and(|s| Kind::parse(s) == Kind::Architecture)
            }))
    {
        Some(Kind::Architecture)
    } else {
        kind
    }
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

fn dependency_met(status: &str) -> bool {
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
    fn record(
        &mut self,
        id: &str,
        origin: Option<String>,
        target: Option<String>,
        observed_at: f64,
        data: Value,
    ) {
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
                root_item: thread.unwrap_or(id).to_owned(),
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
                last_at: observed_at,
            });
            self.tasks.len() - 1
        });
        self.by_ref.insert(id.to_owned(), index);
        self.by_ref.insert(label.to_owned(), index);
        if let Some(thread) = thread {
            self.by_ref.insert(thread.to_owned(), index);
        }
        let task = &mut self.tasks[index];
        task.last_at = task.last_at.max(observed_at);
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
        self.next_matching(None)
    }

    fn next_matching(self, label: Option<&str>) -> (Option<Task>, bool) {
        let queued = self
            .tasks
            .iter()
            .any(|task| task.status == "queued" && label.is_none_or(|label| task.label == label));
        let index = self.tasks.iter().position(|task| {
            task.status == "queued"
                && label.is_none_or(|label| task.label == label)
                && task.dependencies.iter().all(|dependency| {
                    self.by_ref
                        .get(dependency)
                        .is_some_and(|&index| dependency_met(&self.tasks[index].status))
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
    load_queue(conn, room, viewer, now).map(Queue::next)
}

pub(super) fn matching(
    conn: &Connection,
    room: &str,
    viewer: &str,
    now: f64,
    label: &str,
) -> anyhow::Result<(Option<Task>, bool)> {
    load_queue(conn, room, viewer, now).map(|queue| queue.next_matching(Some(label)))
}

fn load_queue(conn: &Connection, room: &str, viewer: &str, now: f64) -> anyhow::Result<Queue> {
    let mut stmt = conn.prepare(
        "SELECT id, origin_session, origin_provider, to_session, observed_at, data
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
        let observed_at: f64 = row.get(4)?;
        let raw: String = row.get(5)?;
        queue.record(
            &id,
            origin,
            target,
            observed_at,
            serde_json::from_str(&raw)?,
        );
    }
    Ok(queue)
}

/// The room's open tasks for the room brief: the newest status per task, newest task first,
/// skipping every status `completed` matches and hiding tasks whose newest thread item is older
/// than 72 hours.
pub(crate) fn open_tasks(conn: &Connection, room: &str, now: f64) -> anyhow::Result<OpenTasks> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, data, caused_by, observed_at FROM bridge_items
         WHERE room = ?1 AND expires_at > ?2
           AND (
             kind = 'task'
             OR (
               kind IN ('decision', 'ask', 'answer', 'blocker', 'waiting_on')
               AND (caused_by IS NOT NULL OR (json_valid(data) AND json_extract(data, '$.thread') IS NOT NULL))
             )
           )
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
        if let Ok(data) = serde_json::from_str::<Value>(&raw) {
            if kind_str == "task" {
                let has_label = data["task"].as_str().is_some_and(|s| !s.trim().is_empty());
                let has_status = data["status"]
                    .as_str()
                    .or_else(|| data["verb"].as_str())
                    .is_some_and(|s| {
                        let s = s.trim();
                        !s.is_empty()
                            && !s.eq_ignore_ascii_case("raise")
                            && !s.eq_ignore_ascii_case("flag")
                    });
                if has_label && has_status {
                    queue.record(&id, None, None, observed_at, data);
                } else {
                    queue.record_thread_activity(&id, caused_by.as_deref(), observed_at, &data);
                }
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
            "SELECT id, data, observed_at FROM bridge_items
             WHERE room = ?1 AND kind = 'task' AND expires_at > ?2
               AND (to_session IS NULL OR to_session = ?3 OR origin_session = ?3)
             ORDER BY seq",
        )?;
        let mut rows = stmt.query(params![room, now, viewer])?;
        let mut queue = Queue::default();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let observed_at: f64 = row.get(2)?;
            if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                queue.record(&id, None, None, observed_at, data);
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
    fn architecture_requires_explicit_task_metadata() {
        assert_eq!(
            kind(&json!({"kind":"build","task":"architecture plan"})),
            Some(Kind::Build)
        );
        assert_eq!(
            kind(&json!({"kind":"build","architecture":true})),
            Some(Kind::Architecture)
        );
        assert_eq!(
            kind(&json!({"kind":"build","task_kind":"architect"})),
            Some(Kind::Architecture)
        );
        assert_eq!(
            kind(&json!({"kind":"review","architecture":true})),
            Some(Kind::Review)
        );
        assert_eq!(kind(&json!({"kind":"browser"})), Some(Kind::Browser));
    }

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
                queue.record(id, None, None, 0.0, data);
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
            0.0,
            json!({"task": "Waiting", "status": "queued", "after": "unknown"}),
        );
        assert!(matches!(queue.next(), (None, true)));
    }

    #[test]
    fn status_less_item_resolving_to_existing_task_changes_nothing() {
        let mut queue = Queue::default();
        queue.record(
            "root-1",
            None,
            Some("orig-target".into()),
            100.0,
            json!({"task": "T1", "status": "queued", "kind": "build", "after": "dep-a"}),
        );
        for (item_id, data) in [
            (
                "noop-none",
                json!({"thread": "root-1", "task": "T1", "kind": "review", "after": "dep-b"}),
            ),
            (
                "noop-empty",
                json!({"thread": "root-1", "task": "T1", "status": "", "kind": "browser"}),
            ),
            (
                "noop-flag",
                json!({"thread": "root-1", "task": "T1", "status": "flag", "depends_on": ["dep-c"]}),
            ),
        ] {
            queue.record(item_id, None, Some("new-target".into()), 200.0, data);
            assert!(
                !queue.by_ref.contains_key(item_id),
                "{item_id} must not enter by_ref"
            );
        }
        assert_eq!(queue.tasks.len(), 1);
        let t = &queue.tasks[0];
        assert_eq!(t.status, "queued");
        assert_eq!(t.kind, Kind::Build);
        assert!(t.dependencies == vec!["dep-a"], "room task routing");
        assert_eq!(t.target.as_deref(), Some("orig-target"));
        assert_eq!(t.last_at, 100.0);
    }

    #[test]
    fn next_requires_10_1_4_done_status_for_dependencies() {
        let make_queue = |status: &str| {
            let mut queue = Queue::default();
            queue.record(
                "dep-root",
                None,
                None,
                0.0,
                json!({"task": "DEP1", "status": status}),
            );
            queue.record(
                "wait-after",
                None,
                None,
                0.0,
                json!({"task": "WAIT1", "status": "queued", "after": "DEP1", "depends_on": ["dep-root"]}),
            );
            queue
        };
        for status in ["drop", "dropped", "shipped"] {
            assert!(
                matches!(make_queue(status).next(), (None, true)),
                "status {status} must keep dependent task waiting"
            );
        }
        for status in [
            "accept",
            "accepted",
            "complete",
            "completed",
            "done",
            "installed",
            "merged",
            "verified",
        ] {
            let (next, queued) = make_queue(status).next();
            assert!(queued);
            assert!(
                next.map(|t| t.label).as_deref() == Some("WAIT1"),
                "room task routing"
            );
        }
    }

    #[test]
    fn open_tasks_skips_rows_with_malformed_json_data() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::bridge::store::BridgeStore::open(&dir.path().join("bridge.db")).unwrap();
        store
            .with_conn(|conn| {
                for (id, kind, summary, data) in [
                    (
                        "ok-task",
                        "task",
                        "Valid open task",
                        r#"{"task":"T-OK","status":"queued"}"#,
                    ),
                    ("bad-decision", "decision", "Broken JSON", "{not valid json"),
                    ("bad-task", "task", "Broken task JSON", "{broken"),
                ] {
                    conn.execute(
                        "INSERT INTO bridge_items
                         (id, room, origin_session, origin_provider, kind, summary, data,
                          to_session, trust, chain, caused_by, body_kind, body_bytes,
                          observed_at, expires_at, origin_worktree)
                         VALUES (?1, 'r_badjson', 'sess-1', 'claude', ?2, ?3, ?4,
                                 NULL, 'observed', '[\"sess-1\"]', NULL, NULL, NULL,
                                 1000.0, 2000.0, '/tmp/repo')",
                        params![id, kind, summary, data],
                    )?;
                }
                let res = open_tasks(conn, "r_badjson", 1000.0).unwrap();
                assert!(
                    res.open == vec![("T-OK".to_owned(), "queued".to_owned())],
                    "room task routing"
                );
                assert_eq!(res.older_hidden, 0);
                Ok(())
            })
            .unwrap();
    }
}
