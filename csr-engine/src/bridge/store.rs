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
use super::scope;
use super::{MAX_CHAIN_LEN, PULL_PAGE_BYTES, PUSH_MAX_ITEMS, PUSH_WINDOW_SECS, SCHEMA};
use crate::companion::{private, wake};

/// Default database file name inside `<keep>`.
pub const DB_FILE: &str = "bridge.db";

/// Normal busy wait (MCP / CLI).
const DEFAULT_BUSY: Duration = Duration::from_millis(500);

/// Hook busy wait (Fable G7: 10 ms, then skip cleanly).
pub const HOOK_BUSY: Duration = Duration::from_millis(10);

/// Window for matching `file_changed` push collisions (30 minutes, Fable G4).
const FILE_COLLISION_WINDOW_SECS: f64 = 1_800.0;

/// Idle window after which a PID-less session (e.g. rollout-only Codex peer) is
/// no longer counted as an active peer.
pub const PIDLESS_IDLE_SECS: f64 = 600.0;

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

/// Fast per-session signal file touched when an addressed (`to = session`) item
/// is published. `PostToolUse` / `PreInvocation(n > 0)` / `Stop` stat this file
/// BEFORE opening `bridge.db` so the miss path does zero SQLite I/O.
pub fn addressed_signal_path(keep: &Path, session: &str) -> PathBuf {
    let hash = blake3::hash(session.as_bytes()).to_hex();
    keep.join("bridge-pending").join(&hash[..16])
}

/// True when `session` may have pending addressed items (cheap single `stat(2)`).
pub fn has_addressed_signal(keep: &Path, session: &str) -> bool {
    addressed_signal_path(keep, session).is_file()
}

/// Fast-path gate for mid-turn (`PostToolUse` / `PreInvocation(n > 0)`) and
/// `Stop` hooks: checks the per-session signal file via a single `stat(2)` and
/// invokes `open_and_run` (opening `bridge.db`) ONLY when the signal exists.
pub fn with_addressed_signal<T>(
    keep: &Path,
    session: &str,
    open_and_run: impl FnOnce() -> Result<Option<T>>,
) -> Result<Option<T>> {
    if !has_addressed_signal(keep, session) {
        return Ok(None);
    }
    open_and_run()
}

/// Create `<keep>/bridge-pending/<hash>` with `0700`/`0600` permissions.
pub fn touch_addressed_signal(keep: &Path, session: &str) {
    let path = addressed_signal_path(keep, session);
    let _ = private::write_atomic(&path, "1", keep);
}

/// Remove `<keep>/bridge-pending/<hash>` once no pending addressed items remain.
pub fn clear_addressed_signal(keep: &Path, session: &str) {
    let _ = std::fs::remove_file(addressed_signal_path(keep, session));
}

/// Fast per-session enrolled marker file checked via a single `stat(2)` on
/// mid-turn `PreInvocation(n > 0)` so running agy sessions enroll once on any
/// invocation and keep subsequent miss paths free of SQLite I/O.
pub fn enrolled_marker_path(keep: &Path, session: &str) -> PathBuf {
    let hash = blake3::hash(session.as_bytes()).to_hex();
    keep.join("bridge-enrolled").join(&hash[..16])
}

/// True when `session` already has a local enrolled marker (single `stat(2)`).
pub fn has_enrolled_marker(keep: &Path, session: &str) -> bool {
    enrolled_marker_path(keep, session).is_file()
}

/// Create `<keep>/bridge-enrolled/<hash>` with `0700`/`0600` permissions.
pub fn touch_enrolled_marker(keep: &Path, session: &str) {
    let path = enrolled_marker_path(keep, session);
    let _ = private::write_atomic(&path, "1", keep);
}

/// Remove `<keep>/bridge-enrolled/<hash>` when a session leaves the bridge.
pub fn clear_enrolled_marker(keep: &Path, session: &str) {
    let _ = std::fs::remove_file(enrolled_marker_path(keep, session));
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

/// One active stream subscription row in `bridge_subscriptions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub subscriber_session: String,
    pub source_session: String,
    /// Either `"all"` or a comma-separated list of lowercase `ItemKind` names.
    pub kinds: String,
    pub since_seq: i64,
}

/// Normalize and validate a subscription `kinds` specification (`"all"` or
/// comma-separated `ItemKind` names).
pub fn normalize_subscription_kinds(kinds: &str) -> Result<String> {
    let trimmed = kinds.trim().to_ascii_lowercase();
    if trimmed == "all" {
        return Ok("all".to_string());
    }
    let mut parsed = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        let Some(kind) = ItemKind::parse(token) else {
            bail!("unknown bridge subscription kind: {token}");
        };
        let canonical = kind.as_str();
        if !parsed.contains(&canonical) {
            parsed.push(canonical);
        }
    }
    if parsed.is_empty() {
        bail!("bridge subscription kinds must be 'all' or at least one item kind");
    }
    Ok(parsed.join(","))
}

/// True when a stored subscription `kinds` string accepts `kind`.
pub fn subscription_matches(kinds: &str, kind: ItemKind) -> bool {
    let trimmed = kinds.trim();
    if trimmed.eq_ignore_ascii_case("all") {
        return true;
    }
    let target = kind.as_str();
    trimmed
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case(target))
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
    conn: Mutex<read_only::OwnedConn>,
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
    left_at REAL,
    reaped INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS bridge_session_models (session TEXT PRIMARY KEY, model TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS bridge_maintenance (name TEXT PRIMARY KEY);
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
    expires_at REAL NOT NULL,
    origin_worktree TEXT NOT NULL DEFAULT ''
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

CREATE TABLE IF NOT EXISTS bridge_subscriptions (
    subscriber_session TEXT NOT NULL,
    source_session TEXT NOT NULL,
    kinds TEXT NOT NULL,
    since_seq INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (subscriber_session, source_session)
);

CREATE TABLE IF NOT EXISTS bridge_turn_guards (
    session TEXT NOT NULL,
    turn_key TEXT NOT NULL,
    mid_turn_count INTEGER NOT NULL DEFAULT 0,
    stop_blocks INTEGER NOT NULL DEFAULT 0,
    updated_at REAL NOT NULL,
    PRIMARY KEY (session, turn_key)
);

CREATE INDEX IF NOT EXISTS idx_bridge_sessions_room ON bridge_sessions(room);
CREATE INDEX IF NOT EXISTS idx_bridge_sessions_pid ON bridge_sessions(agent_pid);
CREATE INDEX IF NOT EXISTS idx_bridge_items_room_seq ON bridge_items(room, seq DESC);
CREATE INDEX IF NOT EXISTS idx_bridge_items_room_time ON bridge_items(room, observed_at);
CREATE INDEX IF NOT EXISTS idx_bridge_items_parent ON bridge_items(room, caused_by);
CREATE INDEX IF NOT EXISTS idx_bridge_items_expires ON bridge_items(expires_at);
CREATE INDEX IF NOT EXISTS idx_bridge_inbox_recipient_state ON bridge_inbox(recipient, state);
CREATE INDEX IF NOT EXISTS idx_bridge_inbox_item ON bridge_inbox(item_id);
CREATE INDEX IF NOT EXISTS idx_bridge_subscriptions_source ON bridge_subscriptions(source_session);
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
        let mut conn =
            Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(busy)?;
        enable_wal(&conn, busy)?;
        conn.execute_batch(SCHEMA_SQL)?;
        conn.execute_batch(turns::SCHEMA_SQL)?;
        conn.execute_batch(turn_tools::SCHEMA_SQL)?;
        conn.execute_batch(agents::SCHEMA_SQL)?;
        conn.execute_batch(presence::SCHEMA_SQL)?;
        super::store_lead::ensure_table(&conn)?;
        super::runs::initialize(&conn)?;
        // A legacy left_at could be a reap or an explicit leave. Keep it sticky
        // until an explicit join. Only a reap recorded from now on is revivable.
        const HAS_REAPED: &str =
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bridge_sessions') WHERE name='reaped')";
        if !conn.query_row(HAS_REAPED, [], |r| r.get::<_, bool>(0))? {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if !tx.query_row(HAS_REAPED, [], |r| r.get::<_, bool>(0))? {
                tx.execute_batch(
                    "ALTER TABLE bridge_sessions ADD COLUMN reaped INTEGER NOT NULL DEFAULT 0",
                )?;
            }
            tx.commit()?;
        }
        let has_wt_col: bool = conn
            .prepare("PRAGMA table_info(bridge_items)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .filter_map(|r| r.ok())
            .any(|name| name == "origin_worktree");
        if !has_wt_col {
            let _ = conn.execute(
                "ALTER TABLE bridge_items ADD COLUMN origin_worktree TEXT NOT NULL DEFAULT ''",
                [],
            );
        }
        retention::migrate(&mut conn)?;
        tighten_db_files(path);
        Ok(Self {
            path: path.to_path_buf(),
            conn: Mutex::new(read_only::OwnedConn::live(conn)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn with_conn<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard.conn)
    }

    /// Return whether this join enrolled or refreshed the session.
    pub fn upsert_session(&self, rec: &SessionRecord, explicit_join: bool) -> Result<bool> {
        self.upsert_session_with_binding(rec, explicit_join, false)
    }

    /// An MCP first call may claim a fresh, PID-less, or reaped-by-other-PID row.
    pub(super) fn claim_mcp_session(&self, rec: &SessionRecord) -> Result<bool> {
        self.upsert_session_with_binding(rec, false, true)
    }

    fn upsert_session_with_binding(
        &self,
        rec: &SessionRecord,
        explicit_join: bool,
        mcp_claim: bool,
    ) -> Result<bool> {
        let live = rec
            .agent_pid
            .is_some_and(|pid| scope::is_agent_process_alive(pid, rec.agent_started_at));
        if mcp_claim && !live {
            return Ok(false);
        }
        let changed = self.with_conn(|conn| {
            Ok(conn.execute(
                "INSERT INTO bridge_sessions
                    (session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)
                 ON CONFLICT(session) DO UPDATE SET
                    provider = excluded.provider,
                    room = excluded.room,
                    worktree = excluded.worktree,
                    agent_pid = COALESCE(excluded.agent_pid, bridge_sessions.agent_pid),
                    agent_started_at = COALESCE(excluded.agent_started_at, bridge_sessions.agent_started_at),
                    last_seen = excluded.last_seen, left_at = NULL, reaped = 0
                 WHERE CASE WHEN ?11 THEN
                     bridge_sessions.provider = excluded.provider AND (
                         (bridge_sessions.left_at IS NULL AND (bridge_sessions.agent_pid IS NULL OR (bridge_sessions.agent_pid = excluded.agent_pid AND bridge_sessions.agent_started_at = excluded.agent_started_at)))
                         OR (bridge_sessions.reaped = 1 AND (bridge_sessions.agent_pid IS NOT excluded.agent_pid OR bridge_sessions.agent_started_at IS NOT excluded.agent_started_at))
                     )
                 ELSE ?9 OR bridge_sessions.left_at IS NULL OR (bridge_sessions.reaped AND ?10 AND (excluded.agent_pid IS NOT bridge_sessions.agent_pid OR excluded.agent_started_at IS NOT bridge_sessions.agent_started_at))
                 END",
                params![
                    rec.session, rec.provider.as_str(), rec.room, rec.worktree,
                    rec.agent_pid.map(i64::from), rec.agent_started_at, rec.last_seen,
                    rec.muted_until, explicit_join, live, mcp_claim,
                ],
            )? != 0)
        })?;
        if changed {
            if let Some(keep) = self.path.parent() {
                touch_enrolled_marker(keep, &rec.session);
            }
        }
        Ok(changed)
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
                "UPDATE bridge_sessions SET left_at = ?2, reaped = 0 WHERE session = ?1",
                params![session, now],
            )?;
            tx.execute(
                "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                 WHERE recipient = ?1 AND state != 'acked'",
                params![session, now],
            )?;
            tx.execute(
                "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                 WHERE state = 'pending'
                   AND item_id IN (
                       SELECT id FROM bridge_items WHERE origin_session = ?1 AND kind = 'context_state'
                   )",
                params![session, now],
            )?;
            tx.commit()?;
            Ok(())
        })?;
        if let Some(keep) = self.path.parent() {
            clear_addressed_signal(keep, session);
            clear_enrolled_marker(keep, session);
        }
        Ok(())
    }

    fn clear_reaped_markers(&self, reaped: &[String]) {
        if !reaped.is_empty() {
            if let Some(keep) = self.path.parent() {
                for sid in reaped {
                    clear_addressed_signal(keep, sid);
                    clear_enrolled_marker(keep, sid);
                }
            }
        }
    }

    /// Reap PID-bound sessions whose OS process exited or whose PID was reused
    /// (different `agent_started_at`), marking `left_at` and clearing pending
    /// inbox rows. Performs zero SQLite writes when all sessions are alive.
    pub fn reap_dead_sessions(&self, room: Option<&str>, now: f64) -> Result<usize> {
        let (reaped, persisted) =
            self.with_conn(|conn| reap_dead_sessions_conn(conn, room, now))?;
        if persisted {
            self.clear_reaped_markers(&reaped);
            Ok(reaped.len())
        } else {
            Ok(0)
        }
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
            tx.execute(
                "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                 WHERE state = 'pending'
                   AND item_id IN (
                       SELECT id FROM bridge_items WHERE origin_session = ?1 AND kind = 'context_state'
                   )",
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
        let now = req.observed_at;
        self.publish_with_turn(req, keep_for_wake, None, false, now)
    }

    pub(super) fn publish_at(
        &self,
        req: PublishRequest,
        keep_for_wake: Option<&Path>,
        turn_key: Option<&str>,
        now: f64,
    ) -> Result<PublishOutcome> {
        self.publish_with_turn(req, keep_for_wake, turn_key, false, now)
    }

    pub fn publish_in_turn(
        &self,
        req: PublishRequest,
        keep_for_wake: Option<&Path>,
        turn_key: &str,
    ) -> Result<PublishOutcome> {
        let now = req.observed_at;
        self.publish_at(req, keep_for_wake, Some(turn_key), now)
    }

    fn publish_with_turn(
        &self,
        req: PublishRequest,
        keep_for_wake: Option<&Path>,
        turn_key: Option<&str>,
        peer_reply: bool,
        now: f64,
    ) -> Result<PublishOutcome> {
        if !peer_reply && req.kind == ItemKind::Turn && req.data["channel"] == "peer_reply" {
            bail!("peer replies must use the hook-observed reply channel");
        }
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

        let expires_at = retention::expires_at(req.kind, req.observed_at, req.ttl_secs)?;
        let id = item_id(&req.room, &req.origin.session, req.kind, &req.event_key);

        let (outcome, wake_sids, addressed_sids, reaped) = self.with_conn(|conn| {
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
                    Vec::new(),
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

            // Reap dead PID-bound sessions in this room before fan-out so exited
            // peers get left_at set, their stale inbox rows cleared, and 0 new rows.
            let reaped = reap_dead_sessions_tx(&tx, Some(&item.room), now)?;

            // Fan out inbox rows atomically to enrolled, active, unmuted peers in the same room.
            // For stream-only kinds (`turn`), if no active subscriber exists, write ZERO rows
            // (no bridge_items row, no bridge_bodies row, no wake).
            let fresh = item.observed_at > now - PUSH_WINDOW_SECS
                && item.expires_at.is_none_or(|at| at > now);
            let recipients = if !fresh {
                Vec::new()
            } else if peer_reply {
                select_peer_recipients(&tx, &item, now)?
            } else {
                select_fanout_recipients(&tx, &item, now)?
            };
            if item.kind.is_stream_only() && recipients.is_empty() && (fresh || !peer_reply) {
                tx.commit()?;
                return Ok((
                    PublishOutcome {
                        item,
                        created: false,
                        recipients: 0,
                        redacted_secrets: total_hits,
                    },
                    Vec::new(),
                    Vec::new(),
                    reaped,
                ));
            }

            retention::insert_item(&tx, &item)?;
            item.seq = tx.last_insert_rowid();
            super::runs::record(&tx, &mut item, &recipients)?;
            turns::link_item(&tx, &item, turn_key, peer_reply)?;

            if let Some((_, ref body_text)) = clean_body {
                tx.execute(
                    "INSERT OR REPLACE INTO bridge_bodies (item_id, text, bytes, created_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![item.id, body_text, body_text.len() as i64, item.observed_at],
                )?;
            }

            for recipient in &recipients {
                tx.execute(
                    "INSERT OR IGNORE INTO bridge_inbox (recipient, item_id, state)
                     VALUES (?1, ?2, 'pending')",
                    params![recipient, item.id],
                )?;
            }

            tx.commit()?;

            let addressed_sids = if item.to.is_some() && !item.kind.is_stream_only() {
                recipients.clone()
            } else {
                Vec::new()
            };
            let mut wake_sids = recipients.clone();
            if !item.kind.is_stream_only() && !wake_sids.contains(&item.origin.session) {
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
                addressed_sids,
                reaped,
            ))
        })?;

        self.clear_reaped_markers(&reaped);
        if let Some(keep) = keep_for_wake {
            for sid in &addressed_sids {
                touch_addressed_signal(keep, sid);
            }
            if !addressed_sids.is_empty() {
                super::agent_delivery::mark_item_for_child(keep, &outcome.item);
            }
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

            let mut stmt = conn.prepare(&format!(
                "SELECT i.seq, i.id, i.room, i.origin_session, i.origin_provider, i.kind,
                        i.summary, i.data, i.to_session, i.trust, i.chain, i.caused_by,
                        i.body_kind, i.body_bytes, i.observed_at, i.expires_at,
                        COALESCE(NULLIF(i.origin_worktree, ''), (SELECT s.worktree FROM bridge_sessions s WHERE s.session = i.origin_session), '')
                 FROM bridge_inbox b
                 JOIN bridge_items i ON i.id = b.item_id
                 WHERE b.recipient = ?1
                   AND b.state = 'pending'
                   AND i.room = ?2
                   AND i.expires_at > ?3
                   AND i.observed_at > ?4
                   {}
                 ORDER BY i.seq ASC",
                delivery::not_held_for_live_child()
            ))?;
            let candidates = stmt
                .query_map(params![recipient, sess.room, now, now - PUSH_WINDOW_SECS], row_to_item)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let candidates = delivery::filter_live_context_state(conn, candidates, now)?;

            let mut ranked: Vec<(u8, i64, BridgeItem)> = Vec::new();
            for item in candidates {
                if is_chain_echo_for(&item, recipient) {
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
        self.pull_filtered(
            recipient,
            room,
            &PullOptions {
                since_seq,
                kinds,
                limit,
                ..Default::default()
            },
            now,
        )
    }

    pub(crate) fn pull_filtered(
        &self,
        recipient: &str,
        room: &str,
        options: &PullOptions<'_>,
        now: f64,
    ) -> Result<Vec<ItemView>> {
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

            let since = options.since.unwrap_or_else(|| {
                if options.opens_history() { f64::NEG_INFINITY } else { now - PUSH_WINDOW_SECS }
            });
            let all = {
                let mut stmt = conn.prepare(
                    "WITH RECURSIVE thread_items(id) AS (
                         SELECT ?7 WHERE ?7 IS NOT NULL
                         UNION
                         SELECT id FROM bridge_items WHERE room = ?1 AND json_extract(data, '$.thread') = ?7
                           AND (to_session IS NULL OR to_session = ?4 OR origin_session = ?4)
                         UNION
                         SELECT i.id FROM bridge_items i JOIN thread_items t ON i.caused_by = t.id
                         WHERE i.room = ?1
                           AND (i.to_session IS NULL OR i.to_session = ?4 OR i.origin_session = ?4)
                     )
                     SELECT seq, id, room, origin_session, origin_provider, kind,
                            summary, data, to_session, trust, chain, caused_by,
                            body_kind, body_bytes, observed_at, expires_at,
                            COALESCE(NULLIF(origin_worktree, ''), (SELECT s.worktree FROM bridge_sessions s WHERE s.session = bridge_items.origin_session), '')
                     FROM bridge_items
                     WHERE room = ?1
                       AND seq > ?2
                       AND expires_at > ?3
                       AND (to_session IS NULL OR to_session = ?4 OR origin_session = ?4)
                       AND observed_at >= ?5 AND observed_at < ?6
                       AND (?7 IS NULL OR id IN (SELECT id FROM thread_items))
                     ORDER BY seq ASC",
                )?;
                let rows = stmt
                    .query_map(params![room, options.since_seq.unwrap_or(0), now, recipient,
                        since, options.before.unwrap_or(f64::INFINITY), options.thread], row_to_item)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            };

            let subscribed_turn_sources: std::collections::HashSet<String> = {
                let mut stmt = conn.prepare(
                    "SELECT source_session, kinds FROM bridge_subscriptions
                     WHERE subscriber_session = ?1",
                )?;
                let rows = stmt
                    .query_map(params![recipient], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows.into_iter()
                    .filter(|(_, k)| subscription_matches(k, ItemKind::Turn))
                    .map(|(src, _)| src)
                    .collect()
            };

            let mut filtered: Vec<BridgeItem> = all
                .into_iter()
                .filter(|item| {
                    if item.kind.is_stream_only() && !item.is_peer_reply() {
                        let explicit_self = item.origin.session == recipient
                            && options.kinds.is_some_and(|ks| ks.contains(&item.kind));
                        return explicit_self
                            || subscribed_turn_sources.contains(&item.origin.session);
                    }
                    true
                })
                .filter(|item| options.kinds.is_none_or(|ks| ks.contains(&item.kind)))
                .filter(|item| {
                    // Never return items echoed back through our own chain, except
                    // explicit replies addressed directly to `recipient`.
                    item.origin.session == recipient || !is_chain_echo_for(item, recipient)
                })
                .collect();
            // The live feed and cursor reads keep their existing sequence
            // order. A history query without a cursor uses decay ranking.
            if options.opens_history() && options.since_seq.is_none() {
                history::rank(conn, room, Some(recipient), &mut filtered, now)?;
            }
            filtered.truncate(options.limit.clamp(1, 50));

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
        Ok(self
            .pull_item(recipient, room, item_id, offset, now)?
            .and_then(|(_, page)| page))
    }

    /// Pull the visible item, including a body page if the body is available.
    pub(crate) fn pull_item(
        &self,
        recipient: &str,
        room: &str,
        item_id: &str,
        offset: usize,
        now: f64,
    ) -> Result<Option<(BridgeItem, Option<BodyPage>)>> {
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
            if item.room != room || item.expires_at.is_some_and(|at| at <= now) {
                return Ok(None);
            }
            if item.kind.is_stream_only() && !item.is_peer_reply() && item.origin.session != recipient {
                let sub_kinds: Option<String> = conn
                    .query_row(
                        "SELECT kinds FROM bridge_subscriptions
                         WHERE subscriber_session = ?1 AND source_session = ?2",
                        params![recipient, item.origin.session],
                        |r| r.get(0),
                    )
                    .optional()?;
                if !sub_kinds.is_some_and(|k| subscription_matches(&k, item.kind)) {
                    return Ok(None);
                }
            }
            if let Some(to) = &item.to {
                if to != recipient && item.origin.session != recipient {
                    return Ok(None);
                }
            }
            let page = match &item.body {
                Some(meta) => conn
                    .query_row(
                        "SELECT text FROM bridge_bodies WHERE item_id = ?1",
                        params![item_id],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                    .map(|text| {
                        let total_bytes = text.len();
                        let start = text.floor_char_boundary(offset.min(total_bytes));
                        let slice = truncate_utf8(&text[start..], PULL_PAGE_BYTES);
                        let end = start + slice.len();
                        BodyPage {
                            item_id: item.id.clone(),
                            body_kind: meta.kind,
                            text: slice.to_string(),
                            offset: start,
                            next_offset: (end < total_bytes).then_some(end),
                            total_bytes,
                        }
                    }),
                None => None,
            };

            let _ = conn.execute(
                "UPDATE bridge_inbox SET state = 'pulled'
                 WHERE recipient = ?1 AND item_id = ?2 AND state IN ('pending', 'pushed')",
                params![recipient, item_id],
            );

            Ok(Some((item, page)))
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
            if item.room != room
                || item.expires_at.is_some_and(|at| at <= now)
                || (item.kind.is_stream_only() && !item.is_peer_reply())
            {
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
                    "UPDATE bridge_inbox SET state = 'acked', acked_at = COALESCE(acked_at, ?3)
                     WHERE recipient = ?1 AND item_id = ?2",
                    params![recipient, id, now],
                )?;
            }
            tx.commit()?;
            Ok(count)
        })
    }

    /// Cheap fingerprint of `bridge.db` changes for the pane's redraw gate.
    pub fn room_fingerprint(&self, room: &str, now: f64) -> Result<u64> {
        let (fp, reaped, persisted) = self.with_conn(|conn| {
            let (dead, persisted) = reap_dead_sessions_conn(conn, Some(room), now)?;
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            let (max_seq, count): (i64, i64) = conn.query_row(
                "SELECT COALESCE(MAX(seq), 0), COUNT(*) FROM bridge_items
                 WHERE room = ?1 AND expires_at > ?2
                   AND (kind != 'turn' OR json_extract(data, '$.channel') = 'peer_reply')",
                params![room, now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let inbox_sig: (i64, i64) = conn.query_row(
                "SELECT COUNT(*), SUM(CASE WHEN state='acked' THEN 1 ELSE 0 END)
                 FROM bridge_inbox b
                 JOIN bridge_items i ON i.id = b.item_id
                 WHERE i.room = ?1 AND i.expires_at > ?2 AND i.observed_at > ?3
                   AND (i.kind != 'turn' OR json_extract(i.data, '$.channel') = 'peer_reply')",
                params![room, now, now - PUSH_WINDOW_SECS],
                |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0))),
            )?;
            let pidless_cutoff = now - PIDLESS_IDLE_SECS;
            let mut peer_count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_sessions
                 WHERE room = ?1
                   AND left_at IS NULL
                   AND (agent_pid IS NOT NULL OR last_seen >= ?2)",
                params![room, pidless_cutoff],
                |r| r.get(0),
            )?;
            if !persisted && !dead.is_empty() {
                peer_count = (peer_count - dead.len() as i64).max(0);
            }
            let turn_sig = turns::room_turn_fingerprint(conn, room)?;
            let agent_sig = agents::room_agent_sig(conn, room, now)?;
            (max_seq, count, inbox_sig, peer_count, turn_sig, agent_sig).hash(&mut h);
            Ok((h.finish(), dead, persisted))
        })?;
        if persisted {
            self.clear_reaped_markers(&reaped);
        }
        Ok(fp)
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

    /// Current highest `seq` in `room` (0 when empty), for anchoring a new
    /// subscription's `since_seq` after seeding.
    pub fn room_max_seq(&self, room: &str) -> Result<i64> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM bridge_items WHERE room = ?1",
                params![room],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
    }

    /// True when at least one other active session (not left, and either alive
    /// with its recorded PID + start time or PID-less within `PIDLESS_IDLE_SECS`)
    /// is enrolled in `room`.
    pub fn has_other_active_peer(&self, room: &str, self_session: &str, now: f64) -> Result<bool> {
        let cutoff = now - PIDLESS_IDLE_SECS;
        let (has_peer, reaped, persisted) = self.with_conn(|conn| {
            let (dead, persisted) = reap_dead_sessions_conn(conn, Some(room), now)?;
            let mut stmt = conn.prepare(
                "SELECT session FROM bridge_sessions
                 WHERE room = ?1
                   AND session != ?2
                   AND left_at IS NULL
                   AND (agent_pid IS NOT NULL OR last_seen >= ?3)",
            )?;
            let rows = stmt
                .query_map(params![room, self_session, cutoff], |r| {
                    r.get::<_, String>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let found = if persisted || dead.is_empty() {
                !rows.is_empty()
            } else {
                rows.iter().any(|s| !dead.contains(s))
            };
            Ok((found, dead, persisted))
        })?;
        if persisted {
            self.clear_reaped_markers(&reaped);
        }
        Ok(has_peer)
    }

    /// List all active rooms and session counts (for CLI status).
    pub fn summary_stats(&self, now: f64) -> Result<(usize, usize, usize)> {
        let (stats, reaped, persisted) = self.with_conn(|conn| {
            let (dead, persisted) = reap_dead_sessions_conn(conn, None, now)?;
            let pidless_cutoff = now - PIDLESS_IDLE_SECS;
            let mut sessions: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_sessions
                 WHERE left_at IS NULL
                   AND (agent_pid IS NOT NULL OR last_seen >= ?1)",
                params![pidless_cutoff],
                |r| r.get(0),
            )?;
            if !persisted && !dead.is_empty() {
                sessions = (sessions - dead.len() as i64).max(0);
            }
            let items: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_items WHERE expires_at > ?1",
                params![now],
                |r| r.get(0),
            )?;
            let pending: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_inbox b
                 JOIN bridge_items i ON i.id = b.item_id
                 WHERE i.expires_at > ?1 AND i.observed_at > ?2 AND b.state IN ('pending', 'pushed')",
                params![now, now - PUSH_WINDOW_SECS],
                |r| r.get(0),
            )?;
            Ok((
                (sessions as usize, items as usize, pending as usize),
                dead,
                persisted,
            ))
        })?;
        if persisted {
            self.clear_reaped_markers(&reaped);
        }
        Ok(stats)
    }
}

fn collect_dead_pid_sessions(conn: &Connection, room: Option<&str>) -> Result<Vec<String>> {
    let rows: Vec<(String, i64, Option<i64>)> = match room {
        Some(r) => {
            let mut stmt = conn.prepare(
                "SELECT session, agent_pid, agent_started_at FROM bridge_sessions
                 WHERE left_at IS NULL AND agent_pid IS NOT NULL AND room = ?1",
            )?;
            let out = stmt
                .query_map(params![r], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out
        }
        None => {
            let mut stmt = conn.prepare(
                "SELECT session, agent_pid, agent_started_at FROM bridge_sessions
                 WHERE left_at IS NULL AND agent_pid IS NOT NULL",
            )?;
            let out = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out
        }
    };
    let mut dead = Vec::new();
    for (session, pid_raw, started_at) in rows {
        let alive = u32::try_from(pid_raw)
            .ok()
            .is_some_and(|pid| scope::is_agent_process_alive(pid, started_at));
        if !alive {
            dead.push(session);
        }
    }
    Ok(dead)
}

fn mark_sessions_left_tx(tx: &Connection, sessions: &[String], now: f64) -> Result<()> {
    for session in sessions {
        tx.execute(
            "UPDATE bridge_sessions SET left_at = ?2, reaped = 1 WHERE session = ?1 AND left_at IS NULL",
            params![session, now],
        )?;
        tx.execute(
            "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
             WHERE recipient = ?1 AND state != 'acked'",
            params![session, now],
        )?;
        tx.execute(
            "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
             WHERE state = 'pending'
               AND item_id IN (
                   SELECT id FROM bridge_items WHERE origin_session = ?1 AND kind = 'context_state'
               )",
            params![session, now],
        )?;
    }
    Ok(())
}

fn reap_dead_sessions_tx(tx: &Connection, room: Option<&str>, now: f64) -> Result<Vec<String>> {
    let dead = collect_dead_pid_sessions(tx, room)?;
    if !dead.is_empty() {
        mark_sessions_left_tx(tx, &dead, now)?;
    }
    Ok(dead)
}

fn reap_dead_sessions_conn(
    conn: &mut Connection,
    room: Option<&str>,
    now: f64,
) -> Result<(Vec<String>, bool)> {
    let dead = collect_dead_pid_sessions(conn, room)?;
    if dead.is_empty() || conn.is_readonly("main").unwrap_or(false) {
        return Ok((dead, false));
    }
    match conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) {
        Ok(tx) => {
            // Another writer may have rebound the pid since the unlocked scan.
            let dead = reap_dead_sessions_tx(&tx, room, now)?;
            tx.commit()?;
            Ok((dead, true))
        }
        Err(e) => {
            let err: anyhow::Error = e.into();
            if is_busy_error(&err) {
                Ok((dead, false))
            } else {
                Err(err)
            }
        }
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
    if item.kind.is_stream_only() {
        return None;
    }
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

/// True when delivering `item` to `recipient` would echo it back through its
/// own provenance chain. Always skips `item.origin.session`. Unaddressed
/// broadcasts skip every session already in `item.chain`, while an explicitly
/// addressed reply (`item.to == Some(recipient)`, e.g. an `answer` back to the
/// asker with `caused_by = ask_id`) is delivered so answers reach the asker.
pub(super) fn is_chain_echo_for(item: &BridgeItem, recipient: &str) -> bool {
    if item.origin.session == recipient {
        // The relay records a local meter transition for the owning session.
        // Agent-published items cannot set Observed trust.
        return !(item.kind == ItemKind::ContextState
            && item.trust == Trust::Observed
            && item.data["local_weekly_gate"] == true
            && item.to.as_deref() == Some(recipient));
    }
    if item.to.as_deref() == Some(recipient) {
        return false;
    }
    item.chain.iter().any(|h| h == recipient)
}

fn select_fanout_recipients(conn: &Connection, item: &BridgeItem, now: f64) -> Result<Vec<String>> {
    if item.kind.is_stream_only() {
        // Stream-only kinds (`turn`) go ONLY to enrolled, active, unmuted
        // subscribers in the same room that asked for this source's stream.
        let mut stmt = conn.prepare(
            "SELECT s.session, s.muted_until, sub.kinds
             FROM bridge_subscriptions sub
             JOIN bridge_sessions s ON s.session = sub.subscriber_session
             WHERE sub.source_session = ?1
               AND s.room = ?2
               AND s.left_at IS NULL",
        )?;
        let rows = stmt
            .query_map(params![item.origin.session, item.room], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<f64>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut out = Vec::new();
        for (sess, muted_until, kinds) in rows {
            if sess == item.origin.session || item.chain.iter().any(|h| h == &sess) {
                continue;
            }
            if muted_until.is_some_and(|u| u > now) {
                continue;
            }
            if !subscription_matches(&kinds, item.kind) {
                continue;
            }
            if let Some(target) = &item.to {
                if target != &sess {
                    continue;
                }
            }
            out.push(sess);
        }
        return Ok(out);
    }

    select_peer_recipients(conn, item, now)
}

fn select_peer_recipients(conn: &Connection, item: &BridgeItem, now: f64) -> Result<Vec<String>> {
    let pidless_cutoff = now - PIDLESS_IDLE_SECS;
    let mut stmt = conn.prepare(
        "SELECT session, muted_until FROM bridge_sessions
         WHERE room = ?1
           AND left_at IS NULL
           AND (agent_pid IS NOT NULL OR last_seen >= ?2)",
    )?;
    let rows = stmt
        .query_map(params![item.room, pidless_cutoff], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut out = Vec::new();
    for (sess, muted_until) in rows {
        if is_chain_echo_for(item, &sess) {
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

fn has_pending_addressed_conn(conn: &Connection, recipient: &str, now: f64) -> Result<bool> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1
             FROM bridge_inbox b
             JOIN bridge_items i ON i.id = b.item_id
             WHERE b.recipient = ?1
               AND b.state = 'pending'
               AND i.to_session = ?1
               AND i.kind != 'turn'
               AND i.expires_at > ?2
               AND i.observed_at > ?3
             LIMIT 1",
            params![recipient, now, now - PUSH_WINDOW_SECS],
            |r| r.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}

fn load_item_by_id(conn: &Connection, id: &str) -> Result<Option<BridgeItem>> {
    conn.query_row(
        "SELECT seq, id, room, origin_session, origin_provider, kind,
                summary, data, to_session, trust, chain, caused_by,
                body_kind, body_bytes, observed_at, expires_at,
                COALESCE(NULLIF(origin_worktree, ''), (SELECT s.worktree FROM bridge_sessions s WHERE s.session = bridge_items.origin_session), '')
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

    let origin_session: String = row.get(3)?;
    let worktree = row
        .get::<_, String>(16)
        .ok()
        .filter(|s| !s.is_empty() && s != "/")
        .or_else(|| {
            data.get("_worktree")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != "/")
                .map(str::to_string)
        })
        .unwrap_or_default();
    Ok(BridgeItem {
        schema: SCHEMA.to_string(),
        id: row.get(1)?,
        seq: row.get(0)?,
        room: row.get(2)?,
        origin: Origin {
            provider,
            session: origin_session,
            worktree,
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
        expires_at: Some(row.get::<_, f64>(15)?).filter(|at| *at != f64::INFINITY),
    })
}

/// Convenience helper for hooks: compute a concise error string without leaking secrets.
pub fn safe_err(e: &anyhow::Error) -> String {
    let raw = format!("{e}");
    let clean = crate::redact::scrub_inline(&raw);
    truncate_utf8(&clean, 240).to_string()
}

/// Auto-join a session, respecting explicit leaves and verifying a resumed process.
pub fn ensure_enrolled(
    store: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
) -> Result<bool> {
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
    )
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
    )?;
    Ok(())
}

#[path = "store_agents.rs"]
mod agents;
pub(crate) use agents::read_room_agents;
#[path = "store_delivery.rs"]
mod delivery;
#[path = "store_history.rs"]
mod history;
pub(crate) use history::PullOptions;

#[path = "store_presence.rs"]
mod presence;
pub use presence::Mode;
#[allow(unused_imports)] // For S2's "you are here" and the CLI; no engine reader yet.
pub(crate) use presence::{read_presence, read_presence_conn, Presence};
mod read_only;
#[path = "store_retention.rs"]
pub(super) mod retention;
#[path = "store_room.rs"]
mod room;
pub(crate) use room::{read_room_peers, room_peers, PaneAttention, PaneRoomItems};

#[path = "store_turns.rs"]
mod turns;
pub(crate) use turns::{PaneTurn, TurnActivity};

#[path = "store_turn_tools.rs"]
mod turn_tools;

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
