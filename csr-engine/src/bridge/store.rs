//! Private WAL SQLite store for the CSR live bridge (`<keep>/bridge.db`).
//!
//! Kept strictly separate from `csr-engine.db` (corpus) and `companion.db`:
//! bridge rows are never imported or embedded, and bridge writes never contend
//! with corpus indexing. Directory is `0700`; database, `-wal` and `-shm` are
//! `0600`. Page cache is capped at 2 MiB (`PRAGMA cache_size = -2048`).

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::item::{
    format_injection, item_id, truncate_utf8, BodyKind, BodyMeta, BridgeItem, ItemKind, Origin,
    Provider, Trust,
};
use super::sanitize::{sanitize_body, sanitize_data, sanitize_summary};
use super::{
    DEFAULT_TTL_SECS, MAX_CHAIN_LEN, MAX_TOTAL_BODY_BYTES, PULL_PAGE_BYTES, PUSH_MAX_ITEMS, SCHEMA,
};
use crate::companion::{private, wake};

/// Default database file name inside `<keep>`.
pub const DB_FILE: &str = "bridge.db";

/// Normal busy wait (MCP / CLI).
const DEFAULT_BUSY: Duration = Duration::from_millis(500);

/// Hook busy wait (Fable G7: 10 ms, then skip cleanly).
pub const HOOK_BUSY: Duration = Duration::from_millis(10);

/// Window for matching `file_changed` push collisions (30 minutes, Fable G4).
const FILE_COLLISION_WINDOW_SECS: f64 = 1_800.0;

/// Current Unix timestamp in seconds.
pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Default bridge database path: `<keep>/bridge.db`.
pub fn default_path(keep: &Path) -> PathBuf {
    keep.join(DB_FILE)
}

/// True when `err` is SQLite lock contention (`SQLITE_BUSY` / `SQLITE_LOCKED`).
pub fn is_busy_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
            matches!(
                e,
                rusqlite::Error::SqliteFailure(f, _)
                    if matches!(
                        f.code,
                        rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                    )
            )
        })
    })
}

/// One enrolled session row in `bridge_sessions`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRecord {
    pub session: String,
    pub provider: Provider,
    pub room: String,
    pub worktree: String,
    pub agent_pid: Option<u32>,
    pub agent_started_at: Option<i64>,
    pub last_seen: f64,
    pub muted_until: Option<f64>,
    pub left_at: Option<f64>,
}

/// Input for publishing a new item into `bridge.db`.
#[derive(Debug, Clone)]
pub struct PublishRequest {
    pub room: String,
    pub origin: Origin,
    pub kind: ItemKind,
    pub summary: String,
    pub data: Value,
    pub to: Option<String>,
    pub body: Option<(BodyKind, String)>,
    /// True for explicit MCP publish (reject body > 64 KiB); false for hooks (truncate).
    pub enforce_body_cap: bool,
    pub trust: Trust,
    pub event_key: String,
    pub caused_by: Option<String>,
    pub observed_at: f64,
    pub ttl_secs: Option<f64>,
}

/// Result of [`BridgeStore::publish`].
#[derive(Debug, Clone, PartialEq)]
pub struct PublishOutcome {
    pub item: BridgeItem,
    pub created: bool,
    pub recipients: usize,
    pub redacted_secrets: usize,
}

/// Delivery state of one recipient's inbox row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxState {
    Pending,
    Pushed,
    Pulled,
    Acked,
}

impl InboxState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Pushed => "pushed",
            Self::Pulled => "pulled",
            Self::Acked => "acked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "pushed" => Some(Self::Pushed),
            "pulled" => Some(Self::Pulled),
            "acked" => Some(Self::Acked),
            _ => None,
        }
    }
}

/// One inbox delivery entry (for pane status and MCP pull responses).
#[derive(Debug, Clone, PartialEq)]
pub struct DeliveryStatus {
    pub recipient: String,
    pub recipient_provider: Option<Provider>,
    pub state: InboxState,
    pub pushed_at: Option<f64>,
    pub acked_at: Option<f64>,
    pub recipient_muted: bool,
}

/// One item returned by `pull_list` or `room_snapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemView {
    pub item: BridgeItem,
    pub deliveries: Vec<DeliveryStatus>,
}

/// Paginated body slice returned by `pull_body` (at most 16 KiB per page).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BodyPage {
    pub item_id: String,
    pub body_kind: BodyKind,
    pub text: String,
    pub offset: usize,
    pub next_offset: Option<usize>,
    pub total_bytes: usize,
}

/// Snapshot of one room for the companion pane or CLI status.
#[derive(Debug, Clone, Default)]
pub struct RoomSnapshot {
    pub peers: Vec<SessionRecord>,
    pub unread_count: usize,
    pub items: Vec<ItemView>,
}

/// Thread-safe handle to `<keep>/bridge.db`.
pub struct BridgeStore {
    path: PathBuf,
    conn: Mutex<Connection>,
}

fn enable_wal(conn: &Connection, busy: Duration) -> Result<()> {
    let began = Instant::now();
    loop {
        match conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0)) {
            Ok(_) => return Ok(()),
            Err(rusqlite::Error::SqliteFailure(f, _))
                if matches!(
                    f.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) && began.elapsed() < busy =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

const SCHEMA_SQL: &str = r#"
PRAGMA synchronous = NORMAL;
PRAGMA cache_size = -2048;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS bridge_sessions (
    session TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    room TEXT NOT NULL,
    worktree TEXT NOT NULL,
    agent_pid INTEGER,
    agent_started_at INTEGER,
    last_seen REAL NOT NULL,
    muted_until REAL,
    left_at REAL
);

CREATE TABLE IF NOT EXISTS bridge_items (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    room TEXT NOT NULL,
    origin_session TEXT NOT NULL,
    origin_provider TEXT NOT NULL,
    kind TEXT NOT NULL,
    summary TEXT NOT NULL,
    data TEXT NOT NULL,
    to_session TEXT,
    trust TEXT NOT NULL,
    chain TEXT NOT NULL,
    caused_by TEXT,
    body_kind TEXT,
    body_bytes INTEGER,
    observed_at REAL NOT NULL,
    expires_at REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS bridge_bodies (
    item_id TEXT PRIMARY KEY,
    text TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    created_at REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS bridge_inbox (
    recipient TEXT NOT NULL,
    item_id TEXT NOT NULL,
    state TEXT NOT NULL,
    pushed_at REAL,
    acked_at REAL,
    PRIMARY KEY (recipient, item_id)
);

CREATE TABLE IF NOT EXISTS bridge_offsets (
    path TEXT PRIMARY KEY,
    inode INTEGER NOT NULL,
    offset INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS bridge_session_files (
    session TEXT NOT NULL,
    path TEXT NOT NULL,
    edited_at REAL NOT NULL,
    PRIMARY KEY (session, path)
);

CREATE INDEX IF NOT EXISTS idx_bridge_sessions_room ON bridge_sessions(room);
CREATE INDEX IF NOT EXISTS idx_bridge_sessions_pid ON bridge_sessions(agent_pid);
CREATE INDEX IF NOT EXISTS idx_bridge_items_room_seq ON bridge_items(room, seq DESC);
CREATE INDEX IF NOT EXISTS idx_bridge_items_expires ON bridge_items(expires_at);
CREATE INDEX IF NOT EXISTS idx_bridge_inbox_recipient_state ON bridge_inbox(recipient, state);
"#;

fn tighten_db_files(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        let _ =
            std::fs::set_permissions(PathBuf::from(name), std::fs::Permissions::from_mode(0o600));
    }
}

impl BridgeStore {
    /// Open or create `bridge.db` with normal 500 ms busy wait.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_busy(path, DEFAULT_BUSY)
    }

    /// Open or create `bridge.db` with the 10 ms hook busy wait (Fable G7).
    pub fn open_for_hook(path: &Path) -> Result<Self> {
        Self::open_with_busy(path, HOOK_BUSY)
    }

    pub fn open_with_busy(path: &Path, busy: Duration) -> Result<Self> {
        let folder = path
            .parent()
            .context("bridge.db path has no parent folder")?;
        private::open_private(path, true, folder)
            .with_context(|| format!("preparing {}", path.display()))?;
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(busy)?;
        enable_wal(&conn, busy)?;
        conn.execute_batch(SCHEMA_SQL)?;
        tighten_db_files(path);
        Ok(Self {
            path: path.to_path_buf(),
            conn: Mutex::new(conn),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn with_conn<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    /// Upsert a session row. When `explicit_join` is false (routine hook auto-join),
    /// a session that explicitly left (`left_at IS NOT NULL`) is kept left.
    pub fn upsert_session(&self, rec: &SessionRecord, explicit_join: bool) -> Result<()> {
        self.with_conn(|conn| {
            let sql = if explicit_join {
                "INSERT INTO bridge_sessions
                    (session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)
                 ON CONFLICT(session) DO UPDATE SET
                    provider = excluded.provider,
                    room = excluded.room,
                    worktree = excluded.worktree,
                    agent_pid = COALESCE(excluded.agent_pid, bridge_sessions.agent_pid),
                    agent_started_at = COALESCE(excluded.agent_started_at, bridge_sessions.agent_started_at),
                    last_seen = excluded.last_seen,
                    left_at = NULL"
            } else {
                "INSERT INTO bridge_sessions
                    (session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)
                 ON CONFLICT(session) DO UPDATE SET
                    provider = excluded.provider,
                    room = excluded.room,
                    worktree = excluded.worktree,
                    agent_pid = COALESCE(excluded.agent_pid, bridge_sessions.agent_pid),
                    agent_started_at = COALESCE(excluded.agent_started_at, bridge_sessions.agent_started_at),
                    last_seen = excluded.last_seen"
            };
            conn.execute(
                sql,
                params![
                    rec.session,
                    rec.provider.as_str(),
                    rec.room,
                    rec.worktree,
                    rec.agent_pid.map(i64::from),
                    rec.agent_started_at,
                    rec.last_seen,
                    rec.muted_until,
                ],
            )?;
            Ok(())
        })
    }

    pub fn touch_session(
        &self,
        session: &str,
        agent_pid: Option<u32>,
        agent_started_at: Option<i64>,
        now: f64,
    ) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE bridge_sessions
                 SET last_seen = ?2,
                     agent_pid = COALESCE(?3, agent_pid),
                     agent_started_at = COALESCE(?4, agent_started_at)
                 WHERE session = ?1",
                params![session, now, agent_pid.map(i64::from), agent_started_at],
            )?;
            Ok(())
        })
    }

    pub fn session_by_id(&self, session: &str) -> Result<Option<SessionRecord>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                 FROM bridge_sessions WHERE session = ?1",
                params![session],
                row_to_session,
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// All sessions currently mapped to `pid`, newest `last_seen` first.
    pub fn sessions_for_pid(&self, pid: u32) -> Result<Vec<SessionRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                 FROM bridge_sessions
                 WHERE agent_pid = ?1
                 ORDER BY last_seen DESC",
            )?;
            let rows = stmt
                .query_map(params![i64::from(pid)], row_to_session)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// Mark a session as having left the bridge and clear its pending deliveries.
    pub fn mark_session_left(&self, session: &str, now: f64) -> Result<()> {
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE bridge_sessions SET left_at = ?2 WHERE session = ?1",
                params![session, now],
            )?;
            tx.execute(
                "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                 WHERE recipient = ?1 AND state != 'acked'",
                params![session, now],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Mute deliveries to `session` until `until` (or indefinitely if `None`).
    /// Clears existing pending inbox rows so unmuting never produces a catch-up burst.
    pub fn mute_session(&self, session: &str, until: Option<f64>, now: f64) -> Result<()> {
        let mute_until = until.unwrap_or(now + 315_360_000.0); // 10 years
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE bridge_sessions SET muted_until = ?2 WHERE session = ?1",
                params![session, mute_until],
            )?;
            tx.execute(
                "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                 WHERE recipient = ?1 AND state != 'acked'",
                params![session, now],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Unmute deliveries to `session`.
    pub fn unmute_session(&self, session: &str) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE bridge_sessions SET muted_until = NULL WHERE session = ?1",
                params![session],
            )?;
            Ok(())
        })
    }

    /// Record that `session` edited `path` at `now` (used for G4 file-collision push).
    pub fn record_touched_file(&self, session: &str, path: &str, now: f64) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO bridge_session_files (session, path, edited_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(session, path) DO UPDATE SET edited_at = excluded.edited_at",
                params![session, path, now],
            )?;
            Ok(())
        })
    }

    /// Validate, sanitize fail-closed, deduplicate, persist, fan out inbox rows,
    /// prune expired/oversize data, and wake listening panes.
    pub fn publish(
        &self,
        req: PublishRequest,
        keep_for_wake: Option<&Path>,
    ) -> Result<PublishOutcome> {
        let (summary, sum_hits) = sanitize_summary(&req.summary)?;
        let (data, data_hits) = sanitize_data(&req.data)?;
        let mut total_hits = sum_hits + data_hits;
        let clean_body = match req.body {
            Some((kind, text)) => {
                let (cleaned, bhits) = sanitize_body(&text, req.enforce_body_cap)?;
                total_hits += bhits;
                Some((kind, cleaned))
            }
            None => None,
        };

        let ttl = req.ttl_secs.unwrap_or(DEFAULT_TTL_SECS).max(1.0);
        let expires_at = req.observed_at + ttl;
        let id = item_id(&req.room, &req.origin.session, req.kind, &req.event_key);

        let (outcome, wake_sids) = self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

            // Idempotent retry: return existing item if already committed.
            if let Some(existing) = load_item_by_id(&tx, &id)? {
                tx.commit()?;
                return Ok((
                    PublishOutcome {
                        item: existing,
                        created: false,
                        recipients: 0,
                        redacted_secrets: total_hits,
                    },
                    Vec::new(),
                ));
            }

            // Build and verify hop chain (max depth 3, no loop back to origin).
            let mut chain = vec![req.origin.session.clone()];
            if let Some(parent_id) = &req.caused_by {
                if let Some(parent_chain) = load_chain_by_id(&tx, parent_id)? {
                    if parent_chain.contains(&req.origin.session) {
                        bail!("echo loop rejected: origin session already in parent chain");
                    }
                    if parent_chain.len() >= MAX_CHAIN_LEN {
                        bail!(
                            "echo hop limit exceeded: parent chain already has {} hops",
                            parent_chain.len()
                        );
                    }
                    // Keep origin first, then upstream hops (unique, <= MAX_CHAIN_LEN).
                    for hop in parent_chain {
                        if !chain.contains(&hop) {
                            chain.push(hop);
                        }
                    }
                }
            }

            let body_meta = clean_body.as_ref().map(|(k, text)| BodyMeta {
                kind: *k,
                bytes: text.len(),
            });

            let mut item = BridgeItem {
                schema: SCHEMA.to_string(),
                id: id.clone(),
                seq: 0,
                room: req.room.clone(),
                origin: req.origin.clone(),
                kind: req.kind,
                summary,
                data,
                to: req.to.clone(),
                body: body_meta,
                trust: req.trust,
                chain,
                caused_by: req.caused_by.clone(),
                observed_at: req.observed_at,
                expires_at,
            };
            item.validate()?;

            let data_json = serde_json::to_string(&item.data)?;
            let chain_json = serde_json::to_string(&item.chain)?;
            tx.execute(
                "INSERT INTO bridge_items (
                    id, room, origin_session, origin_provider, kind, summary, data,
                    to_session, trust, chain, caused_by, body_kind, body_bytes,
                    observed_at, expires_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                params![
                    item.id,
                    item.room,
                    item.origin.session,
                    item.origin.provider.as_str(),
                    item.kind.as_str(),
                    item.summary,
                    data_json,
                    item.to,
                    item.trust.as_str(),
                    chain_json,
                    item.caused_by,
                    item.body.as_ref().map(|b| b.kind.as_str()),
                    item.body.as_ref().map(|b| b.bytes as i64),
                    item.observed_at,
                    item.expires_at,
                ],
            )?;
            item.seq = tx.last_insert_rowid();

            if let Some((_, ref body_text)) = clean_body {
                tx.execute(
                    "INSERT OR REPLACE INTO bridge_bodies (item_id, text, bytes, created_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![item.id, body_text, body_text.len() as i64, item.observed_at],
                )?;
            }

            // Fan out inbox rows atomically to enrolled, active, unmuted peers in the same room.
            let recipients = select_fanout_recipients(&tx, &item, req.observed_at)?;
            for recipient in &recipients {
                tx.execute(
                    "INSERT OR IGNORE INTO bridge_inbox (recipient, item_id, state)
                     VALUES (?1, ?2, 'pending')",
                    params![recipient, item.id],
                )?;
            }

            prune_tx(&tx, req.observed_at)?;
            tx.commit()?;

            let mut wake_sids = recipients.clone();
            if !wake_sids.contains(&item.origin.session) {
                wake_sids.push(item.origin.session.clone());
            }
            Ok((
                PublishOutcome {
                    item,
                    created: true,
                    recipients: recipients.len(),
                    redacted_secrets: total_hits,
                },
                wake_sids,
            ))
        })?;

        if let Some(keep) = keep_for_wake {
            for sid in &wake_sids {
                let _ = wake::notify(keep, sid, wake::Kind::Now);
            }
        }
        Ok(outcome)
    }

    /// Select up to 2 pending push-eligible items for `recipient` in Fable G4 priority
    /// order, WITHOUT marking them pushed yet. Call [`Self::mark_pushed`] ONLY after
    /// stdout flush succeeds (Fable G7).
    pub fn select_for_push(&self, recipient: &str, now: f64) -> Result<Vec<BridgeItem>> {
        self.with_conn(|conn| {
            let Some(sess) = conn
                .query_row(
                    "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                     FROM bridge_sessions WHERE session = ?1",
                    params![recipient],
                    row_to_session,
                )
                .optional()?
            else {
                return Ok(Vec::new());
            };
            if sess.left_at.is_some() || sess.muted_until.is_some_and(|u| u > now) {
                return Ok(Vec::new());
            }

            let touched: std::collections::HashSet<String> = {
                let mut stmt = conn.prepare(
                    "SELECT path FROM bridge_session_files
                     WHERE session = ?1 AND edited_at >= ?2",
                )?;
                let rows = stmt
                    .query_map(params![recipient, now - FILE_COLLISION_WINDOW_SECS], |r| {
                        r.get::<_, String>(0)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows.into_iter().collect()
            };

            let mut stmt = conn.prepare(
                "SELECT i.seq, i.id, i.room, i.origin_session, i.origin_provider, i.kind,
                        i.summary, i.data, i.to_session, i.trust, i.chain, i.caused_by,
                        i.body_kind, i.body_bytes, i.observed_at, i.expires_at
                 FROM bridge_inbox b
                 JOIN bridge_items i ON i.id = b.item_id
                 WHERE b.recipient = ?1
                   AND b.state = 'pending'
                   AND i.room = ?2
                   AND i.expires_at > ?3
                 ORDER BY i.seq ASC",
            )?;
            let candidates = stmt
                .query_map(params![recipient, sess.room, now], row_to_item)?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut ranked: Vec<(u8, i64, BridgeItem)> = Vec::new();
            for item in candidates {
                if item.origin.session == recipient
                    || item.chain.iter().any(|h| h == recipient)
                {
                    continue;
                }
                if let Some(prio) = push_priority(&item, recipient, &touched) {
                    ranked.push((prio, item.seq, item));
                }
            }
            ranked.sort_by_key(|(prio, seq, _)| (*prio, *seq));
            Ok(ranked
                .into_iter()
                .take(PUSH_MAX_ITEMS)
                .map(|(_, _, item)| item)
                .collect())
        })
    }

    /// Format and return pending push items + their ids; caller flushes text first,
    /// then calls [`Self::mark_pushed`].
    pub fn prepare_push(&self, recipient: &str, now: f64) -> Result<Option<(String, Vec<String>)>> {
        let items = self.select_for_push(recipient, now)?;
        let Some(text) = format_injection(&items) else {
            return Ok(None);
        };
        let ids = items.into_iter().map(|i| i.id).collect();
        Ok(Some((text, ids)))
    }

    /// Mark items `pushed` for `recipient` after stdout flush succeeds.
    pub fn mark_pushed(&self, recipient: &str, item_ids: &[String], now: f64) -> Result<usize> {
        if item_ids.is_empty() {
            return Ok(0);
        }
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut updated = 0usize;
            for id in item_ids {
                updated += tx.execute(
                    "UPDATE bridge_inbox SET state = 'pushed', pushed_at = ?3
                     WHERE recipient = ?1 AND item_id = ?2 AND state = 'pending'",
                    params![recipient, id, now],
                )?;
            }
            tx.commit()?;
            Ok(updated)
        })
    }

    /// Pull room items visible to `recipient` (summaries + delivery states).
    /// Advances matching inbox rows from `pending`/`pushed` to `pulled`.
    pub fn pull_list(
        &self,
        recipient: &str,
        room: &str,
        since_seq: Option<i64>,
        kinds: Option<&[ItemKind]>,
        limit: usize,
        now: f64,
    ) -> Result<Vec<ItemView>> {
        let limit = limit.clamp(1, 50);
        self.with_conn(|conn| {
            let Some(sess) = conn
                .query_row(
                    "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                     FROM bridge_sessions WHERE session = ?1",
                    params![recipient],
                    row_to_session,
                )
                .optional()?
            else {
                return Ok(Vec::new());
            };
            if sess.left_at.is_some()
                || sess.room != room
                || sess.muted_until.is_some_and(|u| u > now)
            {
                return Ok(Vec::new());
            }

            let since = since_seq.unwrap_or(0);
            let all = {
                let mut stmt = conn.prepare(
                    "SELECT seq, id, room, origin_session, origin_provider, kind,
                            summary, data, to_session, trust, chain, caused_by,
                            body_kind, body_bytes, observed_at, expires_at
                     FROM bridge_items
                     WHERE room = ?1
                       AND seq > ?2
                       AND expires_at > ?3
                       AND (to_session IS NULL OR to_session = ?4 OR origin_session = ?4)
                     ORDER BY seq ASC",
                )?;
                let rows = stmt
                    .query_map(params![room, since, now, recipient], row_to_item)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            };

            let mut filtered: Vec<BridgeItem> = all
                .into_iter()
                .filter(|item| {
                    kinds
                        .map(|ks| ks.contains(&item.kind))
                        .unwrap_or(true)
                })
                .filter(|item| {
                    // Never return items sent to someone else or echoed back through our own chain.
                    item.origin.session == recipient
                        || !item.chain.iter().any(|h| h == recipient)
                })
                .take(limit)
                .collect();

            if !filtered.is_empty() {
                let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                for item in &filtered {
                    tx.execute(
                        "UPDATE bridge_inbox SET state = 'pulled'
                         WHERE recipient = ?1 AND item_id = ?2 AND state IN ('pending', 'pushed')",
                        params![recipient, item.id],
                    )?;
                }
                tx.commit()?;
            }

            let mut out = Vec::with_capacity(filtered.len());
            for item in filtered.drain(..) {
                let deliveries = load_deliveries(conn, &item.id, now)?;
                out.push(ItemView { item, deliveries });
            }
            Ok(out)
        })
    }

    /// Pull one 16 KiB UTF-8 page of an item's optional body (Fable G6).
    pub fn pull_body(
        &self,
        recipient: &str,
        room: &str,
        item_id: &str,
        offset: usize,
        now: f64,
    ) -> Result<Option<BodyPage>> {
        self.with_conn(|conn| {
            let Some(sess) = conn
                .query_row(
                    "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                     FROM bridge_sessions WHERE session = ?1",
                    params![recipient],
                    row_to_session,
                )
                .optional()?
            else {
                return Ok(None);
            };
            if sess.left_at.is_some() || sess.room != room {
                return Ok(None);
            }
            let Some(item) = load_item_by_id(conn, item_id)? else {
                return Ok(None);
            };
            if item.room != room || item.expires_at <= now {
                return Ok(None);
            }
            if let Some(to) = &item.to {
                if to != recipient && item.origin.session != recipient {
                    return Ok(None);
                }
            }
            let Some(meta) = item.body else {
                return Ok(None);
            };
            let Some(full_text) = conn
                .query_row(
                    "SELECT text FROM bridge_bodies WHERE item_id = ?1",
                    params![item_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            else {
                return Ok(None);
            };
            let total_bytes = full_text.len();
            let start = full_text.floor_char_boundary(offset.min(total_bytes));
            let slice = truncate_utf8(&full_text[start..], PULL_PAGE_BYTES);
            let next_pos = start + slice.len();
            let next_offset = (next_pos < total_bytes).then_some(next_pos);

            let _ = conn.execute(
                "UPDATE bridge_inbox SET state = 'pulled'
                 WHERE recipient = ?1 AND item_id = ?2 AND state IN ('pending', 'pushed')",
                params![recipient, item_id],
            );

            Ok(Some(BodyPage {
                item_id: item.id,
                body_kind: meta.kind,
                text: slice.to_string(),
                offset: start,
                next_offset,
                total_bytes,
            }))
        })
    }

    /// Read an item's full body for the local operator's companion pane (no MCP 20 KiB cap).
    pub fn read_body_for_pane(
        &self,
        room: &str,
        item_id: &str,
        now: f64,
    ) -> Result<Option<(BodyKind, String)>> {
        self.with_conn(|conn| {
            let Some(item) = load_item_by_id(conn, item_id)? else {
                return Ok(None);
            };
            if item.room != room || item.expires_at <= now {
                return Ok(None);
            }
            let Some(meta) = item.body else {
                return Ok(None);
            };
            let text: Option<String> = conn
                .query_row(
                    "SELECT text FROM bridge_bodies WHERE item_id = ?1",
                    params![item_id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(text.map(|t| (meta.kind, t)))
        })
    }

    /// Acknowledge delivery of `item_ids` for `recipient`.
    pub fn ack(&self, recipient: &str, item_ids: &[String], now: f64) -> Result<usize> {
        if item_ids.is_empty() {
            return Ok(0);
        }
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut count = 0usize;
            for id in item_ids {
                count += tx.execute(
                    "UPDATE bridge_inbox SET state = 'acked', acked_at = ?3
                     WHERE recipient = ?1 AND item_id = ?2",
                    params![recipient, id, now],
                )?;
            }
            tx.commit()?;
            Ok(count)
        })
    }

    /// Read room state (active peers, unread count for `viewer_session`, newest items).
    pub fn room_snapshot(
        &self,
        room: &str,
        viewer_session: Option<&str>,
        limit: usize,
        now: f64,
    ) -> Result<RoomSnapshot> {
        self.with_conn(|conn| {
            let mut peer_stmt = conn.prepare(
                "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                 FROM bridge_sessions
                 WHERE room = ?1 AND left_at IS NULL
                 ORDER BY last_seen DESC",
            )?;
            let peers = peer_stmt
                .query_map(params![room], row_to_session)?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let unread_count = if let Some(viewer) = viewer_session {
                let n: i64 = conn.query_row(
                    "SELECT COUNT(*)
                     FROM bridge_inbox b
                     JOIN bridge_items i ON i.id = b.item_id
                     WHERE b.recipient = ?1
                       AND i.room = ?2
                       AND i.expires_at > ?3
                       AND b.state != 'acked'",
                    params![viewer, room, now],
                    |r| r.get(0),
                )?;
                usize::try_from(n).unwrap_or(0)
            } else {
                0
            };

            let mut item_stmt = conn.prepare(
                "SELECT seq, id, room, origin_session, origin_provider, kind,
                        summary, data, to_session, trust, chain, caused_by,
                        body_kind, body_bytes, observed_at, expires_at
                 FROM bridge_items
                 WHERE room = ?1 AND expires_at > ?2
                 ORDER BY seq DESC
                 LIMIT ?3",
            )?;
            let raw_items = item_stmt
                .query_map(params![room, now, limit as i64], row_to_item)?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut items = Vec::with_capacity(raw_items.len());
            for item in raw_items {
                let deliveries = load_deliveries(conn, &item.id, now)?;
                items.push(ItemView { item, deliveries });
            }
            Ok(RoomSnapshot {
                peers,
                unread_count,
                items,
            })
        })
    }

    /// Cheap fingerprint of `bridge.db` changes for the pane's redraw gate.
    pub fn room_fingerprint(&self, room: &str, now: f64) -> Result<u64> {
        self.with_conn(|conn| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            let (max_seq, count): (i64, i64) = conn.query_row(
                "SELECT COALESCE(MAX(seq), 0), COUNT(*) FROM bridge_items
                 WHERE room = ?1 AND expires_at > ?2",
                params![room, now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let inbox_sig: (i64, i64) = conn.query_row(
                "SELECT COUNT(*), SUM(CASE WHEN state='acked' THEN 1 ELSE 0 END)
                 FROM bridge_inbox b
                 JOIN bridge_items i ON i.id = b.item_id
                 WHERE i.room = ?1",
                params![room],
                |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0))),
            )?;
            let peer_count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_sessions WHERE room = ?1 AND left_at IS NULL",
                params![room],
                |r| r.get(0),
            )?;
            (max_seq, count, inbox_sig, peer_count).hash(&mut h);
            Ok(h.finish())
        })
    }

    /// Read saved `(inode, offset)` for a tailed file (Codex rollouts).
    pub fn get_offset(&self, path: &str) -> Result<Option<(u64, u64)>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT inode, offset FROM bridge_offsets WHERE path = ?1",
                params![path],
                |r| {
                    let ino: i64 = r.get(0)?;
                    let off: i64 = r.get(1)?;
                    Ok((ino as u64, off as u64))
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// Persist `(inode, offset)` after commit.
    pub fn set_offset(&self, path: &str, inode: u64, offset: u64) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO bridge_offsets (path, inode, offset)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(path) DO UPDATE SET inode = excluded.inode, offset = excluded.offset",
                params![path, inode as i64, offset as i64],
            )?;
            Ok(())
        })
    }

    /// List all active rooms and session counts (for CLI status).
    pub fn summary_stats(&self, now: f64) -> Result<(usize, usize, usize)> {
        self.with_conn(|conn| {
            let sessions: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_sessions WHERE left_at IS NULL",
                [],
                |r| r.get(0),
            )?;
            let items: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_items WHERE expires_at > ?1",
                params![now],
                |r| r.get(0),
            )?;
            let pending: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_inbox b
                 JOIN bridge_items i ON i.id = b.item_id
                 WHERE i.expires_at > ?1 AND b.state IN ('pending', 'pushed')",
                params![now],
                |r| r.get(0),
            )?;
            Ok((sessions as usize, items as usize, pending as usize))
        })
    }
}

/// Fable G4 push eligibility and priority ordering:
/// 0: addressed `to` me (includes `ask`, `answer`, addressed `task`, etc.)
/// 1: `blocker` or `waiting_on` in my room
/// 2: `file_changed` on a path I edited in the last 30 min
/// 3: amber or red `context_state` edge
/// None: pane and pull only.
fn push_priority(
    item: &BridgeItem,
    recipient: &str,
    recently_edited: &std::collections::HashSet<String>,
) -> Option<u8> {
    if item.to.as_deref() == Some(recipient) {
        return Some(0);
    }
    match item.kind {
        ItemKind::Blocker | ItemKind::WaitingOn => Some(1),
        ItemKind::FileChanged => {
            let path = item.data.get("path").and_then(Value::as_str);
            path.is_some_and(|p| recently_edited.contains(p))
                .then_some(2)
        }
        ItemKind::ContextState => {
            let sev = item.data.get("sev").and_then(Value::as_str);
            matches!(sev, Some("amber" | "red")).then_some(3)
        }
        _ => None,
    }
}

fn select_fanout_recipients(conn: &Connection, item: &BridgeItem, now: f64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT session, muted_until FROM bridge_sessions
         WHERE room = ?1 AND left_at IS NULL",
    )?;
    let rows = stmt
        .query_map(params![item.room], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut out = Vec::new();
    for (sess, muted_until) in rows {
        if sess == item.origin.session || item.chain.iter().any(|h| h == &sess) {
            continue;
        }
        if muted_until.is_some_and(|u| u > now) {
            continue;
        }
        if let Some(target) = &item.to {
            if target != &sess {
                continue;
            }
        }
        out.push(sess);
    }
    Ok(out)
}

fn prune_tx(tx: &Connection, now: f64) -> Result<()> {
    tx.execute(
        "DELETE FROM bridge_inbox WHERE item_id IN (SELECT id FROM bridge_items WHERE expires_at <= ?1)",
        params![now],
    )?;
    tx.execute(
        "DELETE FROM bridge_bodies WHERE item_id IN (SELECT id FROM bridge_items WHERE expires_at <= ?1)",
        params![now],
    )?;
    tx.execute(
        "DELETE FROM bridge_items WHERE expires_at <= ?1",
        params![now],
    )?;

    let total_bytes: i64 = tx.query_row(
        "SELECT COALESCE(SUM(bytes), 0) FROM bridge_bodies",
        [],
        |r| r.get(0),
    )?;
    if total_bytes as usize > MAX_TOTAL_BODY_BYTES {
        let mut over = (total_bytes as usize) - MAX_TOTAL_BODY_BYTES;
        let mut stmt =
            tx.prepare("SELECT item_id, bytes FROM bridge_bodies ORDER BY created_at ASC")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        for (id, bytes) in rows {
            tx.execute("DELETE FROM bridge_bodies WHERE item_id = ?1", params![id])?;
            tx.execute(
                "UPDATE bridge_items SET body_kind = NULL, body_bytes = NULL WHERE id = ?1",
                params![id],
            )?;
            let b = usize::try_from(bytes).unwrap_or(0);
            if b >= over {
                break;
            }
            over -= b;
        }
    }
    Ok(())
}

fn load_item_by_id(conn: &Connection, id: &str) -> Result<Option<BridgeItem>> {
    conn.query_row(
        "SELECT seq, id, room, origin_session, origin_provider, kind,
                summary, data, to_session, trust, chain, caused_by,
                body_kind, body_bytes, observed_at, expires_at
         FROM bridge_items WHERE id = ?1",
        params![id],
        row_to_item,
    )
    .optional()
    .map_err(Into::into)
}

fn load_chain_by_id(conn: &Connection, id: &str) -> Result<Option<Vec<String>>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT chain FROM bridge_items WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| serde_json::from_str::<Vec<String>>(&s).map_err(Into::into))
        .transpose()
}

fn load_deliveries(conn: &Connection, item_id: &str, now: f64) -> Result<Vec<DeliveryStatus>> {
    let mut sessions: HashMap<String, (Provider, bool)> = HashMap::new();
    {
        let mut s = conn.prepare("SELECT session, provider, muted_until FROM bridge_sessions")?;
        let rows = s.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<f64>>(2)?,
            ))
        })?;
        for row in rows.flatten() {
            if let Some(p) = Provider::parse(&row.1) {
                let muted = row.2.is_some_and(|u| u > now);
                sessions.insert(row.0, (p, muted));
            }
        }
    }
    let mut stmt = conn.prepare(
        "SELECT recipient, state, pushed_at, acked_at
         FROM bridge_inbox WHERE item_id = ?1 ORDER BY recipient ASC",
    )?;
    let rows = stmt
        .query_map(params![item_id], |r| {
            let recipient: String = r.get(0)?;
            let state_str: String = r.get(1)?;
            let pushed_at: Option<f64> = r.get(2)?;
            let acked_at: Option<f64> = r.get(3)?;
            Ok((recipient, state_str, pushed_at, acked_at))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(rows
        .into_iter()
        .filter_map(|(recipient, state_str, pushed_at, acked_at)| {
            let state = InboxState::parse(&state_str)?;
            let (provider, muted) = sessions
                .get(&recipient)
                .map(|(p, m)| (Some(*p), *m))
                .unwrap_or((None, false));
            Some(DeliveryStatus {
                recipient,
                recipient_provider: provider,
                state,
                pushed_at,
                acked_at,
                recipient_muted: muted,
            })
        })
        .collect())
}

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
    let prov_str: String = row.get(1)?;
    let provider = Provider::parse(&prov_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("unknown provider {prov_str}"),
            )),
        )
    })?;
    let pid: Option<i64> = row.get(4)?;
    Ok(SessionRecord {
        session: row.get(0)?,
        provider,
        room: row.get(2)?,
        worktree: row.get(3)?,
        agent_pid: pid.and_then(|p| u32::try_from(p).ok()),
        agent_started_at: row.get(5)?,
        last_seen: row.get(6)?,
        muted_until: row.get(7)?,
        left_at: row.get(8)?,
    })
}

fn row_to_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<BridgeItem> {
    let prov_str: String = row.get(4)?;
    let kind_str: String = row.get(5)?;
    let data_str: String = row.get(7)?;
    let trust_str: String = row.get(9)?;
    let chain_str: String = row.get(10)?;
    let body_kind_str: Option<String> = row.get(12)?;
    let body_bytes: Option<i64> = row.get(13)?;

    let parse_err = |col: usize, msg: String| {
        rusqlite::Error::FromSqlConversionFailure(
            col,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, msg)),
        )
    };
    let provider =
        Provider::parse(&prov_str).ok_or_else(|| parse_err(4, format!("provider {prov_str}")))?;
    let kind =
        ItemKind::parse(&kind_str).ok_or_else(|| parse_err(5, format!("kind {kind_str}")))?;
    let data: Value =
        serde_json::from_str(&data_str).map_err(|e| parse_err(7, format!("data json: {e}")))?;
    let trust =
        Trust::parse(&trust_str).ok_or_else(|| parse_err(9, format!("trust {trust_str}")))?;
    let chain: Vec<String> =
        serde_json::from_str(&chain_str).map_err(|e| parse_err(10, format!("chain json: {e}")))?;
    let body = match (body_kind_str, body_bytes) {
        (Some(bk), Some(bb)) => {
            let kind = BodyKind::parse(&bk).ok_or_else(|| parse_err(12, format!("body {bk}")))?;
            Some(BodyMeta {
                kind,
                bytes: usize::try_from(bb).unwrap_or(0),
            })
        }
        _ => None,
    };

    // Worktree is not duplicated in bridge_items; look up best-effort or default "/".
    let origin_session: String = row.get(3)?;
    Ok(BridgeItem {
        schema: SCHEMA.to_string(),
        id: row.get(1)?,
        seq: row.get(0)?,
        room: row.get(2)?,
        origin: Origin {
            provider,
            session: origin_session,
            worktree: data
                .get("_worktree")
                .and_then(Value::as_str)
                .unwrap_or("/")
                .to_string(),
        },
        kind,
        summary: row.get(6)?,
        data,
        to: row.get(8)?,
        body,
        trust,
        chain,
        caused_by: row.get(11)?,
        observed_at: row.get(14)?,
        expires_at: row.get(15)?,
    })
}

/// Convenience helper for hooks: compute a concise error string without leaking secrets.
pub fn safe_err(e: &anyhow::Error) -> String {
    let raw = format!("{e}");
    let clean = crate::redact::scrub_inline(&raw);
    truncate_utf8(&clean, 240).to_string()
}

/// Ensure a session is enrolled in `room` (auto-join unless previously left).
pub fn ensure_enrolled(
    store: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
) -> Result<bool> {
    if let Some(existing) = store.session_by_id(&origin.session)? {
        if existing.left_at.is_some() {
            return Ok(false);
        }
    }
    store.upsert_session(
        &SessionRecord {
            session: origin.session.clone(),
            provider: origin.provider,
            room: room.to_string(),
            worktree: origin.worktree.clone(),
            agent_pid: agent.map(|(pid, _)| pid),
            agent_started_at: agent.map(|(_, started)| started),
            last_seen: now,
            muted_until: None,
            left_at: None,
        },
        false,
    )?;
    Ok(true)
}

/// Explicit join helper (`csr-engine companion bridge join`).
pub fn explicit_join(
    store: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
) -> Result<()> {
    if origin.session.trim().is_empty() {
        return Err(anyhow!("session id cannot be empty"));
    }
    store.upsert_session(
        &SessionRecord {
            session: origin.session.clone(),
            provider: origin.provider,
            room: room.to_string(),
            worktree: origin.worktree.clone(),
            agent_pid: agent.map(|(pid, _)| pid),
            agent_started_at: agent.map(|(_, started)| started),
            last_seen: now,
            muted_until: None,
            left_at: None,
        },
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::item::room_id;
    use crate::redact::DisabledForTest;
    use serde_json::json;

    fn test_store() -> (tempfile::TempDir, PathBuf, BridgeStore) {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let db = default_path(&keep);
        let store = BridgeStore::open(&db).unwrap();
        (dir, keep, store)
    }

    fn enroll(store: &BridgeStore, provider: Provider, session: &str, room: &str, now: f64) {
        let origin = Origin {
            provider,
            session: session.into(),
            worktree: "/repo".into(),
        };
        explicit_join(store, room, &origin, None, now).unwrap();
    }

    fn make_req(
        room: &str,
        provider: Provider,
        session: &str,
        kind: ItemKind,
        summary: &str,
        event_key: &str,
        now: f64,
    ) -> PublishRequest {
        PublishRequest {
            room: room.into(),
            origin: Origin {
                provider,
                session: session.into(),
                worktree: "/repo".into(),
            },
            kind,
            summary: summary.into(),
            data: json!({}),
            to: None,
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: event_key.into(),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        }
    }

    #[test]
    fn private_wal_permissions_retry_idempotence_and_restart_persistence() {
        let (_dir, keep, store) = test_store();
        let room = room_id("/repo/.git");
        enroll(&store, Provider::Claude, "s-claude", &room, 100.0);
        enroll(&store, Provider::Agy, "s-agy", &room, 100.0);

        let req = make_req(
            &room,
            Provider::Claude,
            "s-claude",
            ItemKind::Blocker,
            "Build blocked on missing fixture",
            "ev-1",
            101.0,
        );
        let first = store.publish(req.clone(), Some(&keep)).unwrap();
        assert!(first.created);
        assert_eq!(first.recipients, 1);

        // Retry with same event_key produces 0 duplicate items and 0 duplicate inbox rows.
        let retry = store.publish(req, None).unwrap();
        assert!(!retry.created);
        assert_eq!(retry.item.id, first.item.id);
        assert_eq!(retry.item.seq, first.item.seq);

        // Verify 0700 folder and 0600 db/wal files.
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&keep), 0o700);
        assert_eq!(mode(store.path()), 0o600);
        let mut wal = store.path().as_os_str().to_os_string();
        wal.push("-wal");
        assert_eq!(mode(Path::new(&wal)), 0o600);

        // Reopen across restart: item and pending inbox row survive.
        let db_path = store.path().to_path_buf();
        drop(store);
        let reopened = BridgeStore::open(&db_path).unwrap();
        let pending = reopened.select_for_push("s-agy", 102.0).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, first.item.id);
    }

    #[test]
    fn room_isolation_leave_and_mute_prevent_delivery_and_catchup_burst() {
        let (_dir, _keep, store) = test_store();
        let room_a = room_id("/repo-a/.git");
        let room_b = room_id("/repo-b/.git");
        enroll(&store, Provider::Claude, "a1", &room_a, 100.0);
        enroll(&store, Provider::Agy, "a2", &room_a, 100.0);
        enroll(&store, Provider::Codex, "a3-left", &room_a, 100.0);
        enroll(&store, Provider::Codex, "a4-muted", &room_a, 100.0);
        enroll(&store, Provider::Agy, "b1-other", &room_b, 100.0);

        store.mark_session_left("a3-left", 101.0).unwrap();
        store.mute_session("a4-muted", Some(500.0), 101.0).unwrap();

        let out = store
            .publish(
                make_req(
                    &room_a,
                    Provider::Claude,
                    "a1",
                    ItemKind::Blocker,
                    "Room A blocker",
                    "ev-room-a",
                    102.0,
                ),
                None,
            )
            .unwrap();
        assert_eq!(out.recipients, 1, "only a2 should receive");
        assert_eq!(store.select_for_push("a2", 103.0).unwrap().len(), 1);
        assert!(store.select_for_push("a3-left", 103.0).unwrap().is_empty());
        assert!(store.select_for_push("a4-muted", 103.0).unwrap().is_empty());
        assert!(store.select_for_push("b1-other", 103.0).unwrap().is_empty());

        // Unmuting a4-muted must NOT cause a catch-up burst of items sent while muted.
        store.unmute_session("a4-muted").unwrap();
        assert!(store.select_for_push("a4-muted", 104.0).unwrap().is_empty());
    }

    #[test]
    fn three_hop_echo_chain_and_cycle_are_rejected() {
        let (_dir, _keep, store) = test_store();
        let room = room_id("/repo/.git");
        enroll(&store, Provider::Claude, "A", &room, 100.0);
        enroll(&store, Provider::Agy, "B", &room, 100.0);
        enroll(&store, Provider::Codex, "C", &room, 100.0);
        enroll(&store, Provider::Claude, "D", &room, 100.0);

        let h1 = store
            .publish(
                make_req(
                    &room,
                    Provider::Claude,
                    "A",
                    ItemKind::Ask,
                    "Q1",
                    "k1",
                    101.0,
                ),
                None,
            )
            .unwrap();
        let mut r2 = make_req(
            &room,
            Provider::Agy,
            "B",
            ItemKind::Answer,
            "A1",
            "k2",
            102.0,
        );
        r2.caused_by = Some(h1.item.id.clone());
        let h2 = store.publish(r2, None).unwrap();
        assert_eq!(h2.item.chain, vec!["B", "A"]);

        // A trying to echo B's reply to A back into the loop is rejected.
        let mut loop_req = make_req(
            &room,
            Provider::Claude,
            "A",
            ItemKind::Decision,
            "Loop back",
            "k-loop",
            103.0,
        );
        loop_req.caused_by = Some(h2.item.id.clone());
        assert!(store.publish(loop_req, None).is_err());

        // Hop 3 (C) succeeds (chain = [C, B, A], len 3), then Hop 4 (D) is rejected (> MAX_CHAIN_LEN).
        let mut r3 = make_req(
            &room,
            Provider::Codex,
            "C",
            ItemKind::Decision,
            "Hop3",
            "k3",
            104.0,
        );
        r3.caused_by = Some(h2.item.id);
        let h3 = store.publish(r3, None).unwrap();
        assert_eq!(h3.item.chain.len(), 3);

        let mut r4 = make_req(
            &room,
            Provider::Claude,
            "D",
            ItemKind::Decision,
            "Hop4",
            "k4",
            105.0,
        );
        r4.caused_by = Some(h3.item.id);
        assert!(store.publish(r4, None).is_err());
    }

    #[test]
    fn secret_canaries_never_reach_sqlite_or_wal_bytes_and_scrub_off_writes_zero_rows() {
        let (_dir, _keep, store) = test_store();
        let room = room_id("/repo/.git");
        enroll(&store, Provider::Claude, "s1", &room, 100.0);
        enroll(&store, Provider::Agy, "s2", &room, 100.0);

        let secret = format!("ghp_{}", "Q9w8E7r6".repeat(5));
        let bearer = format!("tok_live_{}", "112233445566778899");
        let mut req = make_req(
            &room,
            Provider::Claude,
            "s1",
            ItemKind::FileChanged,
            &format!("Edited auth.rs with {secret}"),
            "ev-sec",
            101.0,
        );
        req.body = Some((
            BodyKind::Diff,
            format!("+Authorization: Bearer {bearer}\n+const KEY = \"{secret}\";"),
        ));
        req.data = json!({"path": "src/auth.rs", "token": secret});

        let out = store.publish(req, None).unwrap();
        assert!(out.redacted_secrets >= 3);

        // Scan raw SQLite DB and -wal file bytes: zero secret canary bytes may appear!
        for suffix in ["", "-wal"] {
            let mut p = store.path().as_os_str().to_os_string();
            p.push(suffix);
            if let Ok(bytes) = std::fs::read(PathBuf::from(p)) {
                let text = String::from_utf8_lossy(&bytes);
                assert!(!text.contains(&secret), "raw {suffix} leaked github token");
                assert!(!text.contains(&bearer), "raw {suffix} leaked bearer token");
            }
        }

        // With CSR_NO_SECRET_SCRUB=1, publish fails closed and writes 0 rows.
        {
            let _off = DisabledForTest::set(true);
            let res = store.publish(
                make_req(
                    &room,
                    Provider::Claude,
                    "s1",
                    ItemKind::Decision,
                    "Clean text while scrub is off",
                    "ev-off",
                    102.0,
                ),
                None,
            );
            assert!(res.is_err());
        }
        let pulled = store.pull_list("s2", &room, None, None, 20, 103.0).unwrap();
        assert_eq!(pulled.len(), 1, "0 rows written while scrub was off");
    }

    #[test]
    fn push_priority_and_body_paging_and_hook_busy_timeout() {
        let (_dir, _keep, store) = test_store();
        let room = room_id("/repo/.git");
        enroll(&store, Provider::Claude, "s1", &room, 100.0);
        enroll(&store, Provider::Agy, "s2", &room, 100.0);
        store
            .record_touched_file("s2", "src/hot.rs", 100.0)
            .unwrap();

        // Routine decision: pull-only, NOT pushed.
        store
            .publish(
                make_req(
                    &room,
                    Provider::Claude,
                    "s1",
                    ItemKind::Decision,
                    "Routine choice",
                    "d1",
                    101.0,
                ),
                None,
            )
            .unwrap();
        assert!(store.select_for_push("s2", 102.0).unwrap().is_empty());

        // Colliding file edit + direct ask -> direct ask wins priority 0, colliding edit is priority 2.
        let mut fc = make_req(
            &room,
            Provider::Claude,
            "s1",
            ItemKind::FileChanged,
            "Edited src/hot.rs",
            "f1",
            103.0,
        );
        fc.data = json!({"path": "src/hot.rs"});
        fc.body = Some((BodyKind::Diff, "x".repeat(25_000)));
        let fc_out = store.publish(fc, None).unwrap();

        let mut ask = make_req(
            &room,
            Provider::Claude,
            "s1",
            ItemKind::Ask,
            "Check this?",
            "a1",
            104.0,
        );
        ask.to = Some("s2".into());
        let ask_out = store.publish(ask, None).unwrap();

        let pushed = store.select_for_push("s2", 105.0).unwrap();
        assert_eq!(pushed.len(), 2);
        assert_eq!(pushed[0].id, ask_out.item.id, "addressed item ranks first");
        assert_eq!(pushed[1].id, fc_out.item.id, "colliding file ranks second");

        // Body paging returns 16 KiB slices within 20 KiB MCP cap.
        let p1 = store
            .pull_body("s2", &room, &fc_out.item.id, 0, 106.0)
            .unwrap()
            .unwrap();
        assert_eq!(p1.text.len(), PULL_PAGE_BYTES);
        assert_eq!(p1.next_offset, Some(PULL_PAGE_BYTES));
        let p2 = store
            .pull_body("s2", &room, &fc_out.item.id, p1.next_offset.unwrap(), 106.0)
            .unwrap()
            .unwrap();
        assert_eq!(p2.text.len(), 25_000 - PULL_PAGE_BYTES);
        assert_eq!(p2.next_offset, None);

        // Held write lock causes hook connection (10 ms busy) to fail fast instead of blocking.
        let locker = Connection::open(store.path()).unwrap();
        locker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let hook_store = BridgeStore::open_for_hook(store.path()).unwrap();
        let start = Instant::now();
        let err = hook_store
            .mark_pushed("s2", std::slice::from_ref(&ask_out.item.id), 107.0)
            .unwrap_err();
        assert!(is_busy_error(&err), "expected busy error, got {err}");
        assert!(
            start.elapsed() < Duration::from_millis(250),
            "hook busy wait took {:?}",
            start.elapsed()
        );
        locker.execute_batch("ROLLBACK").unwrap();
    }
}
