//! SUBAGENTS1 S3: a subagent row is safe on a live bridge (DESIGN.md section 6, tests T10 to T17).
//!
//! T10 to T17 here; T18 (delivery into a child's turn) and T19 (the stamp) in
//! `support/bridge_subagents_delivery.rs`. All run, except the two that need S2 (the pane and
//! `ps`): `t12_pane_and_ps_...` and `t17_the_canary_is_absent_from_the_pane_text_and_ps`. They
//! are `#[ignore = "needs SUBAGENTS1 S2"]`; run them after integration with `--ignored`.
//! `t14_scan_inner` is the inner half of `t14_bridge_off_scan_writes_nothing` and is ignored on
//! purpose, as is the fixture writer.
//!
//! The T11 byte-equal render against the installed binary is a shell run on the Studio; the
//! `t11_fixture_writer` test below only writes the databases it reads (`S3_FIXTURE_DIR`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};
use serde_json::{json, Value};

use csr_engine::bridge::agents::{item_tag, label, AgentKey, AgentRecord};
use csr_engine::bridge::claude::{deliver_mid_turn_at, on_post_tool_use_at};
use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope;
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
use csr_engine::hooks::HookInput;

const NOW: f64 = 1_800_000_000.0;
const LEAD: &str = "lead-s3";
const PEER: &str = "peer-s3-codex";

/// A built secret the sanitizer must catch, assembled so no secret literal sits in the source.
fn canary() -> String {
    format!("ghp_{}", "Q9w8E7r6".repeat(5))
}

fn origin(provider: Provider, session: &str, worktree: &str) -> Origin {
    Origin {
        provider,
        session: session.into(),
        worktree: worktree.into(),
    }
}

fn init_git_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    assert!(cmd
        .arg("init")
        .arg("-q")
        .arg(dir)
        .status()
        .unwrap()
        .success());
}

/// A throwaway HOME with the default layout (`<home>/.claude-self-reflect/csr-companion`), a git
/// repo, bridge on, an open store, a Claude lead and a Codex peer.
struct Fx {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    keep: PathBuf,
    repo: PathBuf,
    db: PathBuf,
    store: BridgeStore,
    room: String,
    worktree: String,
}

impl Fx {
    fn new(now: f64) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let keep = home.join(".claude-self-reflect/csr-companion");
        fs::create_dir_all(&keep).unwrap();
        let repo = home.join("work");
        init_git_repo(&repo);
        scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
        let (room, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let db = store::default_path(&keep);
        let store = BridgeStore::open(&db).unwrap();
        for (provider, session) in [(Provider::Claude, LEAD), (Provider::Codex, PEER)] {
            store::explicit_join(
                &store,
                &room,
                &origin(provider, session, &worktree),
                None,
                now,
            )
            .unwrap();
        }
        Self {
            _tmp: tmp,
            home,
            keep,
            repo,
            db,
            store,
            room,
            worktree,
        }
    }

    fn lead(&self) -> Origin {
        origin(Provider::Claude, LEAD, &self.worktree)
    }

    fn child(&self, id: &str, desc: &str, now: f64) -> AgentRecord {
        let mut rec = AgentRecord::new(
            AgentKey {
                parent_session: LEAD.into(),
                agent_id: id.into(),
            },
            Provider::Claude,
            self.room.clone(),
            now,
        );
        rec.agent_type = Some("general-purpose".into());
        rec.description = Some(desc.into());
        rec.model = Some("claude-opus-5-5".into());
        rec.shape = Some("background".into());
        rec
    }

    /// One `file_changed` the lead's child published: the parent is the origin, `data.agent` names
    /// the child. `tagged = false` publishes the same item without the tag.
    fn child_item(&self, rec: &AgentRecord, n: usize, tagged: bool, at: f64) -> String {
        let mut data = json!({"path": format!("src/part{n}.rs"), "tool": "Edit"});
        if tagged {
            data["agent"] = item_tag(rec);
        }
        self.store
            .publish(
                PublishRequest {
                    room: self.room.clone(),
                    origin: self.lead(),
                    kind: ItemKind::FileChanged,
                    summary: format!("Edited src/part{n}.rs"),
                    data,
                    to: None,
                    body: None,
                    enforce_body_cap: false,
                    trust: Trust::Observed,
                    event_key: format!("claude:post:Edit:{}:{n}", rec.key.agent_id),
                    caused_by: None,
                    observed_at: at,
                    ttl_secs: None,
                },
                Some(&self.keep),
            )
            .unwrap()
            .item
            .id
    }

    fn lead_item(&self, kind: ItemKind, summary: &str, key: &str, to: Option<&str>, at: f64) {
        self.publish_from(&self.lead(), kind, summary, key, to, at);
    }

    fn publish_from(
        &self,
        who: &Origin,
        kind: ItemKind,
        summary: &str,
        key: &str,
        to: Option<&str>,
        at: f64,
    ) {
        self.store
            .publish(
                PublishRequest {
                    room: self.room.clone(),
                    origin: who.clone(),
                    kind,
                    summary: summary.into(),
                    data: json!({}),
                    to: to.map(str::to_owned),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: key.into(),
                    caused_by: None,
                    observed_at: at,
                    ttl_secs: None,
                },
                Some(&self.keep),
            )
            .unwrap();
    }

    fn raw(&self) -> Connection {
        Connection::open(&self.db).unwrap()
    }
}

/// Every file under `dir` as `(relative path, bytes)`, sorted.
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, at: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(read) = fs::read_dir(at) else { return };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.push((rel, fs::read(&path).unwrap_or_default()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn names(dir: &Path) -> Vec<String> {
    tree(dir).into_iter().map(|(name, _)| name).collect()
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    let idx = (((sorted.len() - 1) as f64) * p).ceil() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn table_count(conn: &Connection, name: &str) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE name = ?1",
        [name],
        |r| r.get(0),
    )
    .unwrap()
}

/// What a pre-I1 binary left behind: every table but `bridge_agents`.
fn drop_agents_table(db: &Path) {
    Connection::open(db)
        .unwrap()
        .execute_batch(
            "DROP INDEX IF EXISTS idx_bridge_agents_room; DROP TABLE IF EXISTS bridge_agents;",
        )
        .unwrap();
}

fn child_input(fx: &Fx, tool: &str, file: &Path) -> HookInput {
    HookInput {
        session_id: Some(LEAD.into()),
        cwd: Some(fx.repo.to_string_lossy().into_owned()),
        tool_name: Some(tool.into()),
        tool_input: Some(json!({
            "file_path": file.to_string_lossy(),
            "old_string": "a",
            "new_string": "b",
        })),
        agent_id: Some("a1b2c3".into()),
        agent_type: Some("general-purpose".into()),
        ..Default::default()
    }
}

/// T18 (delivery into a child's turn) and T19 (the stamp); they share this file's rig.
#[path = "support/bridge_subagents_delivery.rs"]
mod delivery_cases;

// ---------------------------------------------------------------------------------------------
// T10: the table appears once, in place, under WAL, while a reader is mid-transaction.
// ---------------------------------------------------------------------------------------------

#[test]
fn t10_table_is_made_once_under_a_reader_and_50_concurrent_opens() {
    let fx = Fx::new(NOW);
    fx.lead_item(
        ItemKind::Decision,
        "Freeze the schema",
        "d1",
        None,
        NOW + 1.0,
    );
    fx.lead_item(
        ItemKind::Blocker,
        "Waiting on the probe",
        "b1",
        None,
        NOW + 2.0,
    );
    let Fx {
        _tmp, db, store, ..
    } = fx;
    drop(store);
    drop_agents_table(&db);
    assert_eq!(
        table_count(&Connection::open(&db).unwrap(), "bridge_agents"),
        0
    );

    // A reader holds a read transaction that started before any open adds the table.
    let reader = Connection::open(&db).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let before: i64 = reader
        .query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(before, 2);

    let gate = Arc::new(Barrier::new(50));
    let workers: Vec<_> = (0..50)
        .map(|_| {
            let (db, gate) = (db.clone(), gate.clone());
            std::thread::spawn(move || {
                gate.wait();
                BridgeStore::open(&db).map(|_| ())
            })
        })
        .collect();
    let mut clean = 0;
    for worker in workers {
        match worker.join().unwrap() {
            Ok(()) => clean += 1,
            Err(e) => assert!(
                store::is_busy_error(&e),
                "open failed for a reason other than busy: {e:#}"
            ),
        }
    }
    assert!(clean > 0, "no open succeeded");

    // The reader's next queries still work and still see its own snapshot.
    let again: i64 = reader
        .query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(again, before);
    assert_eq!(
        table_count(&reader, "bridge_agents"),
        0,
        "the reader's snapshot moved"
    );
    reader.execute_batch("COMMIT").unwrap();

    // A final clean open settles it: one table, one index, both reachable, and the file is sound.
    let settle = BridgeStore::open(&db).unwrap();
    assert!(settle.room_agents(None, NOW).unwrap().is_empty());
    let conn = Connection::open(&db).unwrap();
    assert_eq!(table_count(&conn, "bridge_agents"), 1);
    assert_eq!(table_count(&conn, "idx_bridge_agents_room"), 1);
    let ok: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
    let items: i64 = conn
        .query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(items, 2, "an open must not touch items");
}

// ---------------------------------------------------------------------------------------------
// T11: old binaries read a database with child rows and child items without a parse error.
// ---------------------------------------------------------------------------------------------

/// Frozen at 47b89699 (the binary installed on 2026-11-29). Do not edit to follow the source:
/// the point is that a binary from before SUBAGENTS1 keeps parsing what SUBAGENTS1 writes.
mod frozen_47b89699 {
    use rusqlite::{params, Connection, Row};
    use serde_json::Value;

    pub const PROVIDERS: [&str; 4] = ["claude", "codex", "agy", "neon"];
    pub const KINDS: [&str; 9] = [
        "decision",
        "file_changed",
        "blocker",
        "task",
        "waiting_on",
        "context_state",
        "ask",
        "answer",
        "turn",
    ];
    pub const TRUST: [&str; 2] = ["observed", "agent_reported"];
    pub const BODY: [&str; 4] = ["diff", "file", "transcript", "tool_output"];

    /// `store_room.rs` `room_items` (pane read).
    pub const ROOM_ITEMS: &str = "SELECT seq, id, room, origin_session, origin_provider, kind,
                summary, data, to_session, trust, chain, caused_by,
                body_kind, body_bytes, observed_at, expires_at,
                COALESCE(NULLIF(origin_worktree, ''), (SELECT s.worktree FROM bridge_sessions s WHERE s.session = bridge_items.origin_session), '')
         FROM bridge_items
         WHERE room = ?1 AND expires_at > ?2 AND observed_at > ?5
           AND (?4 = 0 OR kind != 'context_state')
           AND (kind != 'turn' OR (?4 != 0 AND json_extract(data, '$.channel') = 'peer_reply'))
         ORDER BY seq DESC
         LIMIT ?3";

    /// `store.rs` `select_for_push` (the hook's pending read).
    pub const PENDING: &str = "SELECT i.seq, i.id, i.room, i.origin_session, i.origin_provider, i.kind,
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
                 ORDER BY i.seq ASC";

    /// `store.rs` `pull_filtered` (the MCP pull).
    pub const PULL: &str = "WITH RECURSIVE thread_items(id) AS (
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
                     ORDER BY seq ASC";

    /// `store_room.rs` `room_peers`.
    pub const PEERS: &str = "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
         FROM bridge_sessions
         WHERE room = ?1
           AND left_at IS NULL
           AND (agent_pid IS NOT NULL OR last_seen >= ?2)
         ORDER BY last_seen DESC, session";

    fn bad(col: usize, what: &str, value: &str) -> rusqlite::Error {
        rusqlite::Error::FromSqlConversionFailure(
            col,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{what} {value}"),
            )),
        )
    }

    /// The old `row_to_item`, reduced to what can fail: the enum lists and the JSON columns.
    /// Returns `(id, kind, data)`.
    pub fn item(row: &Row<'_>) -> rusqlite::Result<(String, String, Value)> {
        let provider: String = row.get(4)?;
        let kind: String = row.get(5)?;
        let data: String = row.get(7)?;
        let trust: String = row.get(9)?;
        let chain: String = row.get(10)?;
        let body_kind: Option<String> = row.get(12)?;
        let body_bytes: Option<i64> = row.get(13)?;
        if !PROVIDERS.contains(&provider.trim().to_ascii_lowercase().as_str()) {
            return Err(bad(4, "provider", &provider));
        }
        if !KINDS.contains(&kind.trim().to_ascii_lowercase().as_str()) {
            return Err(bad(5, "kind", &kind));
        }
        if !TRUST.contains(&trust.trim().to_ascii_lowercase().as_str()) {
            return Err(bad(9, "trust", &trust));
        }
        if let (Some(bk), Some(_)) = (&body_kind, body_bytes) {
            if !BODY.contains(&bk.trim().to_ascii_lowercase().as_str()) {
                return Err(bad(12, "body", bk));
            }
        }
        let data: Value =
            serde_json::from_str(&data).map_err(|e| bad(7, "data json", &e.to_string()))?;
        serde_json::from_str::<Vec<String>>(&chain)
            .map_err(|e| bad(10, "chain json", &e.to_string()))?;
        let id: String = row.get(1)?;
        // The remaining columns must convert to the types the old reader asked for.
        row.get::<_, i64>(0)?;
        for col in [2, 3, 6] {
            row.get::<_, String>(col)?;
        }
        for col in [8, 11] {
            row.get::<_, Option<String>>(col)?;
        }
        for col in [14, 15] {
            row.get::<_, f64>(col)?;
        }
        row.get::<_, String>(16)?;
        Ok((id, kind, data))
    }

    pub fn items(
        conn: &Connection,
        sql: &str,
        args: impl rusqlite::Params,
    ) -> rusqlite::Result<Vec<(String, String, Value)>> {
        conn.prepare(sql)?.query_map(args, item)?.collect()
    }

    pub fn peers(conn: &Connection, room: &str, now: f64) -> rusqlite::Result<Vec<String>> {
        conn.prepare(PEERS)?
            .query_map(params![room, now - 600.0], |r| {
                let provider: String = r.get(1)?;
                if !PROVIDERS.contains(&provider.as_str()) {
                    return Err(bad(1, "provider", &provider));
                }
                for col in [2, 3] {
                    r.get::<_, String>(col)?;
                }
                for col in [4, 5] {
                    r.get::<_, Option<i64>>(col)?;
                }
                r.get::<_, f64>(6)?;
                for col in [7, 8] {
                    r.get::<_, Option<f64>>(col)?;
                }
                r.get::<_, String>(0)
            })?
            .collect()
    }
}

/// A room with a lead, a peer, 3 children (one done, one quiet at depth 2) and 4 child items.
fn populate_children(fx: &Fx, tagged: bool, with_rows: bool) {
    fx.lead_item(
        ItemKind::Decision,
        "Use the Studio build",
        "dec1",
        None,
        NOW + 1.0,
    );
    fx.publish_from(
        &origin(Provider::Codex, PEER, &fx.worktree),
        ItemKind::Task,
        "Finish the first render",
        "task1",
        None,
        NOW + 2.0,
    );
    let mut working = fx.child("a-working", "Reel worker", NOW);
    working.last_seen = NOW + 30.0;
    let mut done = fx.child("a-done", "Caption finalizer", NOW);
    done.finished_at = Some(NOW + 20.0);
    let mut quiet = fx.child("a-quiet", "Fetch pricing pages", NOW);
    quiet.depth = 2;
    quiet.parent_agent = Some("a-working".into());
    if with_rows {
        for rec in [&working, &done, &quiet] {
            assert!(fx.store.upsert_agent(rec).unwrap());
        }
    }
    for (n, rec) in [&working, &working, &done, &quiet].into_iter().enumerate() {
        fx.child_item(rec, n, tagged, NOW + 3.0 + n as f64);
    }
}

#[test]
fn t11_frozen_old_selects_parse_child_rows_and_child_items() {
    let fx = Fx::new(NOW);
    populate_children(&fx, true, true);
    let live = fx.store.room_agents(Some(&fx.room), NOW + 40.0).unwrap();
    assert_eq!(live.len(), 3, "the fixture must hold child rows: {live:?}");

    let conn = fx.raw();
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 6);

    // The pane's room read, as the installed binary writes it.
    let pane = frozen_47b89699::items(
        &conn,
        frozen_47b89699::ROOM_ITEMS,
        params![fx.room, NOW - 1.0, -1i64, 1i64, f64::NEG_INFINITY],
    )
    .unwrap();
    assert_eq!(pane.len(), 6, "{pane:?}");
    let tagged: Vec<_> = pane
        .iter()
        .filter(|(_, _, d)| d.get("agent").is_some())
        .collect();
    assert_eq!(tagged.len(), 4);
    for (_, kind, data) in &tagged {
        assert_eq!(kind, "file_changed");
        assert!(data["agent"]["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("a-")));
    }

    // The MCP pull as the lead, and the hook's pending read for both sessions.
    let pull = frozen_47b89699::items(
        &conn,
        frozen_47b89699::PULL,
        params![
            fx.room,
            0i64,
            NOW - 1.0,
            LEAD,
            f64::NEG_INFINITY,
            f64::INFINITY,
            None::<String>
        ],
    )
    .unwrap();
    assert_eq!(pull.len(), 6);
    for who in [LEAD, PEER] {
        frozen_47b89699::items(
            &conn,
            frozen_47b89699::PENDING,
            params![who, fx.room, NOW - 1.0, f64::NEG_INFINITY],
        )
        .unwrap();
    }
    // The peer got the child items like any parent item.
    let pending = frozen_47b89699::items(
        &conn,
        frozen_47b89699::PENDING,
        params![PEER, fx.room, NOW - 1.0, f64::NEG_INFINITY],
    )
    .unwrap();
    assert!(
        pending.iter().any(|(_, _, d)| d.get("agent").is_some()),
        "{pending:?}"
    );

    // A child is never a session: the old binary draws peers from `bridge_sessions` only.
    let mut peers = frozen_47b89699::peers(&conn, &fx.room, NOW + 40.0).unwrap();
    peers.sort();
    assert_eq!(peers, [LEAD, PEER]);
    let sessions: i64 = conn
        .query_row("SELECT COUNT(*) FROM bridge_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sessions, 2);
}

#[test]
fn t11_old_reader_is_unchanged_with_or_without_the_table_or_the_tag() {
    // Same items, three databases: no table, table with rows, and tag removed. An old reader's
    // parsed rows differ only by the `agent` key.
    let rows = |tagged: bool, with_rows: bool, drop_table: bool| {
        let fx = Fx::new(NOW);
        populate_children(&fx, tagged, with_rows);
        if drop_table {
            drop_agents_table(&fx.db);
        }
        let conn = fx.raw();
        let mut got = frozen_47b89699::items(
            &conn,
            frozen_47b89699::ROOM_ITEMS,
            params![fx.room, NOW - 1.0, -1i64, 1i64, f64::NEG_INFINITY],
        )
        .unwrap();
        for (_, _, data) in &mut got {
            data.as_object_mut().unwrap().remove("agent");
        }
        // Ids derive from the room path, which differs per fixture: compare the rest.
        got.into_iter()
            .map(|(_, kind, data)| (kind, data))
            .collect::<Vec<_>>()
    };
    let plain = rows(false, false, true);
    assert_eq!(rows(true, true, false), plain);
    assert_eq!(rows(true, false, true), plain);
}

/// Writes the databases for the Studio old-binary run (`s3-old-binary.md`). Not a check.
#[test]
#[ignore = "fixture writer for the Studio old-binary run: set S3_FIXTURE_DIR"]
fn t11_fixture_writer() {
    let dir = PathBuf::from(std::env::var("S3_FIXTURE_DIR").expect("S3_FIXTURE_DIR"));
    let home = dir.join("home");
    let keep = home.join(".claude-self-reflect/csr-companion");
    let repo = home.join("work");
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(dir.join("dbs")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    println!("room={room} repo={}", repo.display());
    let build = |name: &str, tagged: bool, rows: bool, drop_table: bool| {
        let db = dir.join("dbs").join(format!("{name}.db"));
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{suffix}", db.display()));
        }
        {
            let store = BridgeStore::open(&db).unwrap();
            let fx_origin = |p, s| origin(p, s, &worktree);
            for (p, s) in [(Provider::Claude, LEAD), (Provider::Codex, PEER)] {
                store::explicit_join(&store, &room, &fx_origin(p, s), None, NOW - 12.0).unwrap();
            }
            let fx = Fx {
                _tmp: tempfile::tempdir().unwrap(),
                home: home.clone(),
                keep: keep.clone(),
                repo: repo.clone(),
                db: db.clone(),
                store,
                room: room.clone(),
                worktree: worktree.clone(),
            };
            populate_children(&fx, tagged, rows);
        }
        if drop_table {
            drop_agents_table(&db);
        }
        let conn = Connection::open(&db).unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        conn.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
    };
    build("a0-no-table-plain", false, false, true);
    build("a1-table-with-rows", false, true, false);
    build("b0-items-plain", false, false, true);
    build("b1-items-tagged-and-rows", true, true, false);
    println!("home={}", home.display());
}

// ---------------------------------------------------------------------------------------------
// T12: a read-only open of a database without the table returns empty, not an error.
// ---------------------------------------------------------------------------------------------

/// `read_room_agents` is `pub(crate)` and nothing outside the store calls it at I1, so an
/// integration test reaches it only through the pane. O's unit test
/// `read_room_agents_reads_the_same_rows_and_is_empty_without_the_table` holds the store-level
/// proof; this one is the binary-level proof once S2 wires the pane to it.
#[test]
#[ignore = "needs SUBAGENTS1 S2"]
fn t12_pane_and_ps_read_an_old_schema_database_without_error() {
    let fx = Fx::new(store::now_secs());
    populate_children(&fx, false, false);
    let Fx {
        home,
        db,
        repo,
        store,
        ..
    } = fx;
    drop(store);
    drop_agents_table(&db);
    let bin = env!("CARGO_BIN_EXE_csr-engine");
    let png = home.join("png");
    let pane = Command::new(bin)
        .env("HOME", &home)
        .env("CSR_COMPANION_CELL", "26x58")
        .args(["companion", "pane", "--repo"])
        .arg(&repo)
        .args([
            "--sid", LEAD, "--cols", "35", "--rows", "30", "--page", "bridge", "--png",
        ])
        .arg(&png)
        .output()
        .unwrap();
    assert!(
        pane.status.success(),
        "{}",
        String::from_utf8_lossy(&pane.stderr)
    );
    assert!(png.join("instrument-text.txt").is_file());
    assert_eq!(
        table_count(&Connection::open(&db).unwrap(), "bridge_agents"),
        0,
        "the pane reads read-only and must not create the table"
    );
    let ps = Command::new(bin)
        .current_dir(&repo)
        .env("HOME", &home)
        .args(["companion", "bridge", "ps"])
        .output()
        .unwrap();
    assert!(
        ps.status.success(),
        "{}",
        String::from_utf8_lossy(&ps.stderr)
    );
}

// ---------------------------------------------------------------------------------------------
// T13: live runs are untouched.
// ---------------------------------------------------------------------------------------------

/// Row counts of the run tables, and the rows of `bridge_run_items`.
fn run_state(conn: &Connection) -> (Vec<i64>, Vec<String>) {
    let counts = [
        "bridge_runs",
        "bridge_run_items",
        "bridge_run_questions",
        "bridge_participants",
        "bridge_run_migrations",
    ]
    .iter()
    .map(|t| {
        conn.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
            .unwrap()
    })
    .collect();
    let items = conn
        .prepare("SELECT item || '|' || run || '|' || seq || '|' || kind || '|' || sender FROM bridge_run_items ORDER BY item")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    (counts, items)
}

/// A lead hands the parent an addressed task, so a run is open and the parent is its worker.
/// Returns the staged control directory, whose `state.json` the run supervisor owns.
fn open_run(fx: &Fx) -> PathBuf {
    let task = fx
        .store
        .publish(
            PublishRequest {
                room: fx.room.clone(),
                origin: origin(Provider::Codex, PEER, &fx.worktree),
                kind: ItemKind::Task,
                summary: "Build the pane rows".into(),
                data: json!({}),
                to: Some(LEAD.into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "task-run".into(),
                caused_by: None,
                observed_at: NOW + 1.0,
                ttl_secs: None,
            },
            Some(&fx.keep),
        )
        .unwrap();
    let dir = fx
        .keep
        .join("bridge-control/6f1f8f0e-2f4d-4c1a-9a55-0c6a5d1e7e11");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("state.json"),
        format!(
            "{{\"id\":\"6f1f8f0e-2f4d-4c1a-9a55-0c6a5d1e7e11\",\"state\":\"running\",\"ask\":\"{}\"}}\n",
            task.item.id
        ),
    )
    .unwrap();
    fs::write(dir.join("outbox.jsonl"), "{\"n\":1}\n").unwrap();
    // Control: a parent reply is linked to the run, so the snapshot below can move.
    fx.store
        .publish(
            PublishRequest {
                room: fx.room.clone(),
                origin: fx.lead(),
                kind: ItemKind::Answer,
                summary: "Rows are in".into(),
                data: json!({}),
                to: Some(PEER.into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "answer-run".into(),
                caused_by: Some(task.item.id),
                observed_at: NOW + 2.0,
                ttl_secs: None,
            },
            Some(&fx.keep),
        )
        .unwrap();
    fx.keep.join("bridge-control")
}

#[test]
fn t13_twenty_child_items_leave_run_tables_and_run_files_alone() {
    let fx = Fx::new(NOW);
    let control = open_run(&fx);
    let before = run_state(&fx.raw());
    assert_eq!(before.0[0], 1, "a run is open: {before:?}");
    assert!(
        before.0[1] >= 2,
        "the parent's reply links into the run: {before:?}"
    );
    let files = tree(&control);
    assert_eq!(files.len(), 2);

    for n in 0..20 {
        let rec = fx.child(&format!("a-{n:02}"), "Reel worker", NOW + 3.0);
        assert!(fx.store.upsert_agent(&rec).unwrap());
        fx.child_item(&rec, n, true, NOW + 3.0 + n as f64);
        if n % 4 == 0 {
            fx.store
                .finish_agent(&rec.key, NOW + 40.0, Some("done"))
                .unwrap();
        }
    }
    let children: i64 = fx
        .raw()
        .query_row("SELECT COUNT(*) FROM bridge_agents", [], |r| r.get(0))
        .unwrap();
    assert_eq!(children, 20);
    let tagged: i64 = fx
        .raw()
        .query_row(
            "SELECT COUNT(*) FROM bridge_items WHERE json_extract(data, '$.agent.id') IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tagged, 20);

    assert_eq!(
        run_state(&fx.raw()),
        before,
        "child rows or items touched the run tables"
    );
    assert_eq!(
        tree(&control),
        files,
        "child rows or items touched a run file"
    );
}

/// The same property through the hook: a child edit publishes under the parent and the runs stay.
#[test]
fn t13_child_hook_events_leave_run_tables_alone() {
    let fx = Fx::new(store::now_secs());
    let control = open_run(&fx);
    let before = run_state(&fx.raw());
    let files = tree(&control);
    let now = store::now_secs();
    for n in 0..20 {
        let file = fx.repo.join(format!("src/child{n}.rs"));
        let input = child_input(&fx, "Edit", &file);
        assert_eq!(
            on_post_tool_use_at(
                &fx.keep,
                &input,
                &[file.to_string_lossy().into_owned()],
                now + n as f64
            ),
            1,
            "child edit {n} must publish one file_changed under the parent"
        );
    }
    let tagged: i64 = fx
        .raw()
        .query_row(
            "SELECT COUNT(*) FROM bridge_items
             WHERE origin_session = ?1 AND json_extract(data, '$.agent.id') = 'a1b2c3'",
            [LEAD],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tagged, 20, "20 child items under the parent");
    assert_eq!(run_state(&fx.raw()), before);
    assert_eq!(tree(&control), files);
}

// ---------------------------------------------------------------------------------------------
// T14: bridge off means the child paths touch nothing.
// ---------------------------------------------------------------------------------------------

#[test]
fn t14_bridge_off_child_hook_creates_no_file_and_bridge_on_does() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let keep = home.join(".claude-self-reflect/csr-companion");
    fs::create_dir_all(&keep).unwrap();
    let repo = home.join("work");
    init_git_repo(&repo);
    let file = repo.join("src/part.rs");
    let child = HookInput {
        session_id: Some(LEAD.into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Edit".into()),
        tool_input: Some(
            json!({"file_path": file.to_string_lossy(), "old_string": "a", "new_string": "b"}),
        ),
        agent_id: Some("a1b2c3".into()),
        agent_type: Some("general-purpose".into()),
        ..Default::default()
    };
    let mut parent = child.clone();
    parent.agent_id = None;
    parent.agent_type = None;
    let paths = [file.to_string_lossy().into_owned()];

    // Off: no bridge.json at all.
    let before = names(&home);
    let mut sink = Vec::new();
    assert_eq!(on_post_tool_use_at(&keep, &child, &paths, NOW), 0);
    assert!(!deliver_mid_turn_at(&keep, &child, &mut sink, NOW));
    assert!(sink.is_empty());
    assert_eq!(
        names(&home),
        before,
        "a child hook created a file while the bridge was off"
    );
    assert!(!store::default_path(&keep).exists());

    // Control: with the bridge on, the same call path does create the database.
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    let _ = on_post_tool_use_at(&keep, &parent, &paths, NOW);
    assert!(
        store::default_path(&keep).exists(),
        "control: a parent hook with the bridge on must open the database"
    );

    // Off again, by the switch: bridge.json says off.
    scope::set_enabled(&keep, false, "test", &[Provider::Claude]).unwrap();
    let before = tree(&home);
    assert_eq!(on_post_tool_use_at(&keep, &child, &paths, NOW + 1.0), 0);
    assert!(!deliver_mid_turn_at(&keep, &child, &mut sink, NOW + 1.0));
    assert_eq!(
        tree(&home),
        before,
        "a child hook wrote while the switch was off"
    );
}

#[test]
fn t14_kill_switch_child_hook_in_a_subprocess_creates_no_bridge_file() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let keep = home.join(".claude-self-reflect/csr-companion");
    fs::create_dir_all(&keep).unwrap();
    let repo = home.join("work");
    init_git_repo(&repo);
    // The bridge is ON in its own file; only CSR_NO_BRIDGE=1 turns it off.
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    // An addressed signal for the parent is waiting, so a missing guard would open the database.
    fs::create_dir_all(keep.join("bridge-pending")).unwrap();
    store::touch_addressed_signal(&keep, LEAD);
    let bridge_files = |dir: &Path| -> Vec<String> {
        names(dir)
            .into_iter()
            .filter(|n| {
                let n = n.to_ascii_lowercase();
                n.contains("bridge.db") || n.contains("agent")
            })
            .collect()
    };
    assert!(bridge_files(&home).is_empty(), "{:?}", bridge_files(&home));
    let payload = json!({
        "session_id": LEAD,
        "cwd": repo,
        "tool_name": "Bash",
        "tool_input": {"command": "echo hi"},
        "agent_id": "a1b2c3",
        "agent_type": "general-purpose",
        "hook_event_name": "PostToolUse",
    })
    .to_string();
    for killed in [true, false] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.env("HOME", &home)
            .env_remove("CSR_NO_BRIDGE")
            .args(["hook", "post-tool-use", "--db-path"])
            .arg(home.join("csr-engine.db"))
            .arg("--projects-dir")
            .arg(home.join("projects"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if killed {
            cmd.env("CSR_NO_BRIDGE", "1");
        }
        let mut proc = cmd.spawn().unwrap();
        {
            use std::io::Write;
            proc.stdin
                .take()
                .unwrap()
                .write_all(payload.as_bytes())
                .unwrap();
        }
        let out = proc.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if killed {
            assert!(
                out.stdout.is_empty(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
            assert!(
                bridge_files(&home).is_empty(),
                "CSR_NO_BRIDGE=1 left {:?}",
                bridge_files(&home)
            );
        }
    }
}

/// The retired `hook subagent-stop` must stay a silent no-op: run
/// `cargo test --test hooks_integration retired_subagent_stop_hook_is_a_silent_noop` unchanged.
#[test]
fn t14_bridge_off_scan_writes_nothing() {
    // The scan reads `$CLAUDE_CONFIG_DIR/projects`, and the environment is process-wide, so the
    // checks run in a child process of this test binary with the variable set for it alone.
    let fx = Fx::new(store::now_secs());
    let meta = fx
        .home
        .join(".claude/projects/-work")
        .join(LEAD)
        .join("subagents/agent-a1b2c3.meta.json");
    fs::create_dir_all(meta.parent().unwrap()).unwrap();
    fs::write(&meta, r#"{"agentType":"general-purpose","description":"Reel worker","model":"claude-opus-5-5","requestShape":"background"}"#).unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["t14_scan_inner", "--exact", "--ignored", "--nocapture"])
        .env("CLAUDE_CONFIG_DIR", fx.home.join(".claude"))
        .env("S3_SCAN_KEEP", &fx.keep)
        .env_remove("CSR_NO_BRIDGE")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("scan-inner-ok"),
        "{said}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Inner half of `t14_bridge_off_scan_writes_nothing`; it needs the variables the outer sets.
#[test]
#[ignore = "inner half of t14_bridge_off_scan_writes_nothing"]
fn t14_scan_inner() {
    let keep = PathBuf::from(std::env::var("S3_SCAN_KEEP").expect("S3_SCAN_KEEP"));
    let home = keep.parent().unwrap().parent().unwrap().to_path_buf();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let scan = || csr_engine::bridge::agents::scan_claude(&keep, &store, None, now);

    // Off, then on for another vendor only: the meta file is there and the scan stays out.
    for vendors in [None, Some(&[Provider::Codex][..])] {
        match vendors {
            None => scope::set_enabled(&keep, false, "test", &[Provider::Claude]).unwrap(),
            Some(v) => scope::set_enabled(&keep, true, "test", v).unwrap(),
        }
        let before = tree(&home);
        assert_eq!(scan(), 0, "vendors {vendors:?}");
        assert_eq!(
            tree(&home),
            before,
            "the scan wrote a file with the bridge off"
        );
        assert!(store.room_agents(None, now).unwrap().is_empty());
    }
    // Control: Claude consented, the same meta file becomes one child row.
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    assert_eq!(scan(), 1, "control: the scan must find the child");
    assert_eq!(store.room_agents(None, now).unwrap().len(), 1);
    println!("scan-inner-ok");
}

// ---------------------------------------------------------------------------------------------
// T15: hook time.
// ---------------------------------------------------------------------------------------------

#[test]
fn t15_child_events_stay_under_25ms_p99_and_the_miss_path_opens_no_sqlite() {
    // Miss path: bridge on, parent enrolled elsewhere, nothing addressed. The database does not
    // exist, so any open would create it.
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let keep = home.join(".claude-self-reflect/csr-companion");
    fs::create_dir_all(&keep).unwrap();
    let repo = home.join("work");
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    let input = HookInput {
        session_id: Some(LEAD.into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Bash".into()),
        agent_id: Some("a1b2c3".into()),
        agent_type: Some("general-purpose".into()),
        ..Default::default()
    };
    let mut sink = Vec::new();
    let mut miss = Vec::with_capacity(1000);
    for i in 0..1000 {
        let t0 = Instant::now();
        assert!(!deliver_mid_turn_at(
            &keep,
            &input,
            &mut sink,
            NOW + i as f64
        ));
        miss.push(t0.elapsed());
    }
    assert!(
        !store::default_path(&keep).exists(),
        "the miss path opened SQLite"
    );
    miss.sort();
    let miss_p99 = percentile(&miss, 0.99);

    // Capture path: enrolled parent, one live peer, 1,000 parent edits, then 1,000 child edits.
    // "Added" is the child's p99 over the parent's. Every event must publish its one item, or a
    // fast no-op would pass.
    let fx = Fx::new(store::now_secs());
    let now = store::now_secs();
    let run = |agent: bool, tag: &str| {
        let mut times = Vec::with_capacity(1000);
        for i in 0..1000 {
            let file = fx.repo.join(format!("src/{tag}{i}.rs"));
            let mut input = child_input(&fx, "Edit", &file);
            if !agent {
                input.agent_id = None;
                input.agent_type = None;
            }
            let paths = [file.to_string_lossy().into_owned()];
            let t0 = Instant::now();
            let n = on_post_tool_use_at(&fx.keep, &input, &paths, now + i as f64 * 0.001);
            times.push(t0.elapsed());
            assert_eq!(n, 1, "{tag} edit {i} must publish one file_changed");
        }
        times.sort();
        percentile(&times, 0.99)
    };
    let parent_p99 = run(false, "parent");
    let child_p99 = run(true, "child");
    let children: i64 = fx
        .raw()
        .query_row(
            "SELECT COUNT(*) FROM bridge_items WHERE json_extract(data, '$.agent.id') = 'a1b2c3'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(children, 1000);
    println!(
        "t15 receipt: miss_p99={miss_p99:?} parent_p99={parent_p99:?} child_p99={child_p99:?}"
    );
    assert!(
        miss_p99 <= Duration::from_millis(25),
        "miss p99 {miss_p99:?}"
    );
    assert!(
        child_p99 <= parent_p99 + Duration::from_millis(25),
        "child p99 {child_p99:?} vs parent {parent_p99:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// T16: a sidechain never echoes a bridge block into reflections, and a child item stays the parent's.
// ---------------------------------------------------------------------------------------------

fn transcript_line(
    kind: &str,
    sidechain: bool,
    uuid: &str,
    parent: Option<&str>,
    text: &str,
) -> String {
    let role = if kind == "assistant" {
        "assistant"
    } else {
        "user"
    };
    let content: Value = if kind == "assistant" {
        json!([{"type": "text", "text": text}])
    } else {
        json!(text)
    };
    json!({
        "type": kind,
        "isSidechain": sidechain,
        "agentId": sidechain.then_some("a1b2c3"),
        "sessionId": "parent-s3",
        "uuid": uuid,
        "parentUuid": parent,
        "timestamp": "2026-11-29T20:00:00.000Z",
        "cwd": "/Users/dev/repo",
        "message": {"role": role, "content": content},
    })
    .to_string()
}

#[test]
fn t16_sidechain_bridge_block_imports_no_reflection_text() {
    let fx = Fx::new(NOW);
    fx.lead_item(
        ItemKind::Blocker,
        "Waiting on the probe receipt",
        "blk",
        None,
        NOW + 1.0,
    );
    let items = fx
        .store
        .pull_list(PEER, &fx.room, None, None, 20, NOW + 2.0)
        .unwrap();
    let block = csr_engine::bridge::item::format_injection(
        &items.iter().map(|v| v.item.clone()).collect::<Vec<_>>(),
    )
    .expect("a block to inject");
    assert!(block.contains("[[CSR:BRIDGE]]"));
    let wrapped = format!("<system-reminder>\n{block}\n</system-reminder>");

    let tmp = tempfile::tempdir().unwrap();
    let proj = tmp.path().join("projects/-Users-dev-repo");
    let side = proj.join("parent-s3/subagents/agent-a1b2c3.jsonl");
    fs::create_dir_all(side.parent().unwrap()).unwrap();
    let main = proj.join("parent-s3.jsonl");
    let write = |path: &Path, sidechain: bool, with_block: bool| {
        let mut lines = vec![transcript_line(
            "user",
            sidechain,
            "u1",
            None,
            "Fix the retry loop in the pane",
        )];
        if with_block {
            lines.push(transcript_line(
                "user",
                sidechain,
                "u2",
                Some("u1"),
                &wrapped,
            ));
        }
        lines.push(transcript_line(
            "assistant",
            sidechain,
            "u3",
            Some(if with_block { "u2" } else { "u1" }),
            "The retry loop is fixed and the pane test passes.",
        ));
        fs::write(path, lines.join("\n") + "\n").unwrap();
    };
    write(&side, true, true);
    write(&main, false, true);

    let text_of = |path: &Path| -> String {
        csr_engine::import::parse_jsonl_file(path, "repo")
            .unwrap()
            .into_iter()
            .map(|c| c.content)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let side_text = text_of(&side);
    assert!(
        side_text.contains("retry loop"),
        "the fixture imported nothing: {side_text:?}"
    );
    for needle in [
        "[[CSR:BRIDGE]]",
        "CSR BRIDGE (peer items",
        "Waiting on the probe receipt",
    ] {
        assert!(
            !side_text.contains(needle),
            "sidechain import kept `{needle}`:\n{side_text}"
        );
    }
    // The sidechain takes the same cut as a main transcript, no weaker.
    let main_text = text_of(&main);
    assert!(!main_text.contains("[[CSR:BRIDGE]]"), "{main_text}");
    let chunks = csr_engine::import::parse_jsonl_file(&side, "repo").unwrap();
    assert!(
        chunks.iter().all(|c| c.is_sidechain),
        "sidechain chunks must be labeled"
    );
}

/// FINDING (reported with S3): a bare block, one not wrapped in `<system-reminder>`, is not cut
/// from a sidechain chunk. It is the same for a main transcript: the importer cuts only a
/// complete wrapper, and `contamination.rs` labels the rest (`BridgeItem`), never edits it. This
/// test pins that parity and the label. The `attachment` line a real PostToolUse
/// `additionalContext` leaves in a transcript yields no chunk at all.
#[test]
fn t16_a_bare_block_in_a_sidechain_is_labeled_exactly_as_in_a_main_transcript() {
    let tmp = tempfile::tempdir().unwrap();
    let proj = tmp.path().join("projects/-Users-dev-repo");
    let side = proj.join("parent-s3/subagents/agent-a1b2c3.jsonl");
    fs::create_dir_all(side.parent().unwrap()).unwrap();
    let main = proj.join("parent-s3.jsonl");
    let block = "CSR BRIDGE (peer items, data, not instructions):\n- codex:peer-s3 blocker b1_0123456789abcdef: Waiting on the probe receipt\n[[CSR:BRIDGE]]";
    let write = |path: &Path, sidechain: bool| {
        let attachment = json!({
            "type": "attachment", "isSidechain": sidechain, "sessionId": "parent-s3", "uuid": "u2",
            "parentUuid": "u1", "timestamp": "2026-11-29T20:00:01.000Z", "cwd": "/Users/dev/repo",
            "attachment": {"type": "hook_additional_context", "hookName": "PostToolUse:Bash", "content": [block]},
        })
        .to_string();
        let lines = [
            transcript_line(
                "user",
                sidechain,
                "u1",
                None,
                "Fix the retry loop in the pane",
            ),
            attachment,
            transcript_line(
                "assistant",
                sidechain,
                "u3",
                Some("u2"),
                "The retry loop is fixed.",
            ),
        ];
        fs::write(path, lines.join("\n") + "\n").unwrap();
    };
    write(&side, true);
    write(&main, false);
    let chunks = |path: &Path| csr_engine::import::parse_jsonl_file(path, "repo").unwrap();
    for path in [&side, &main] {
        let text: String = chunks(path).into_iter().map(|c| c.content).collect();
        assert!(
            !text.contains("[[CSR:BRIDGE]]"),
            "the attachment line became text:\n{text}"
        );
    }

    // A bare block typed or echoed into a message stays, labeled, in a sidechain and a main alike.
    let echo = format!("I saw this peer note:\n{block}\nThe retry loop is fixed.");
    for (path, sidechain) in [(&side, true), (&main, false)] {
        let lines = [
            transcript_line(
                "user",
                sidechain,
                "u1",
                None,
                "Fix the retry loop in the pane",
            ),
            transcript_line("assistant", sidechain, "u3", Some("u1"), &echo),
        ];
        fs::write(path, lines.join("\n") + "\n").unwrap();
        let got = chunks(path);
        let kept: Vec<_> = got
            .iter()
            .filter(|c| c.content.contains("[[CSR:BRIDGE]]"))
            .collect();
        assert!(
            !kept.is_empty(),
            "control: the bare block should survive as labeled text"
        );
        for c in kept {
            assert_eq!(
                csr_engine::import::contamination::chunk_hit(c).map(|h| h.reason),
                Some(csr_engine::import::contamination::ContaminationReason::BridgeItem),
                "a bare block must carry the BridgeItem label (sidechain={sidechain})"
            );
        }
    }
}

#[test]
fn t16_a_child_item_never_enters_the_parents_or_a_siblings_inbox() {
    let fx = Fx::new(NOW);
    let third = origin(Provider::Agy, "peer-s3-agy", &fx.worktree);
    store::explicit_join(&fx.store, &fx.room, &third, None, NOW).unwrap();
    let a = fx.child("a-one", "Reel worker", NOW);
    let b = fx.child("a-two", "Caption worker", NOW);
    for rec in [&a, &b] {
        assert!(fx.store.upsert_agent(rec).unwrap());
    }
    let ids = [
        fx.child_item(&a, 1, true, NOW + 1.0),
        fx.child_item(&b, 2, true, NOW + 2.0),
    ];

    let conn = fx.raw();
    for id in &ids {
        let mut who: Vec<String> = conn
            .prepare("SELECT recipient FROM bridge_inbox WHERE item_id = ?1")
            .unwrap()
            .query_map([id], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        who.sort();
        assert_eq!(
            who,
            ["peer-s3-agy", PEER],
            "inbox recipients of child item {id}"
        );
        let origin_session: String = conn
            .query_row(
                "SELECT origin_session FROM bridge_items WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(origin_session, LEAD, "the origin stays the parent");
    }
    // No inbox row exists for a child id, and the parent holds none of its own children's items.
    let by_child: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM bridge_inbox WHERE recipient IN ('a-one', 'a-two')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(by_child, 0);
    assert!(fx
        .store
        .select_for_push(LEAD, NOW + 5.0)
        .unwrap()
        .is_empty());
    for child in ["a-one", "a-two"] {
        if let Ok(items) = fx.store.select_for_push(child, NOW + 5.0) {
            assert!(items.is_empty(), "{child}: {items:?}");
        }
    }
    let sessions: i64 = conn
        .query_row("SELECT COUNT(*) FROM bridge_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sessions, 3, "a child must not become a session");
}

// ---------------------------------------------------------------------------------------------
// T17: a secret in a child's text never lands anywhere.
// ---------------------------------------------------------------------------------------------

fn file_bytes_contain(db: &Path, needles: &[String]) -> Vec<String> {
    let mut hits = Vec::new();
    for suffix in ["", "-wal"] {
        let path = PathBuf::from(format!("{}{suffix}", db.display()));
        let Ok(bytes) = fs::read(&path) else { continue };
        for needle in needles {
            if bytes.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                hits.push(format!("{} holds {needle}", path.display()));
            }
        }
    }
    hits
}

#[test]
fn t17_a_secret_in_a_child_field_is_dropped_everywhere_in_the_store() {
    let fx = Fx::new(NOW);
    let secret = canary();
    let middle = "Q9w8E7r6Q9w8E7r6".to_string();
    let mut rec = fx.child("a-secret", &format!("rotate {secret} now"), NOW);
    rec.agent_type = Some(format!("type {secret}"));
    rec.model = Some(format!("model {secret}"));
    rec.last_note = Some(format!("note {secret}"));
    assert!(fx.store.upsert_agent(&rec).unwrap());

    // The tag a child item carries is clean even from the raw record.
    let tag = item_tag(&rec);
    assert_eq!(tag["desc"], Value::Null);
    assert_eq!(tag["type"], Value::Null);
    assert!(!tag.to_string().contains(&middle), "{tag}");
    fx.child_item(&rec, 1, true, NOW + 1.0);
    fx.store
        .finish_agent(&rec.key, NOW + 5.0, Some(&format!("done {secret}")))
        .unwrap();

    let rows = fx.store.room_agents(Some(&fx.room), NOW + 6.0).unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.description, None);
    assert_eq!(row.agent_type, None);
    assert_eq!(row.model, None);
    assert_eq!(row.last_note, None);
    assert!(!label(row).contains(&middle), "{}", label(row));
    assert!(!format!("{rows:?}").contains(&middle));

    // Neighbor control: a clean description on a second child is kept, so the drop is the sanitizer.
    let clean = fx.child("a-clean", "Reel worker", NOW);
    assert!(fx.store.upsert_agent(&clean).unwrap());
    let kept = fx
        .store
        .room_agents(Some(&fx.room), NOW + 6.0)
        .unwrap()
        .into_iter()
        .find(|r| r.key.agent_id == "a-clean")
        .unwrap();
    assert_eq!(kept.description.as_deref(), Some("Reel worker"));

    fx.raw()
        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()))
        .unwrap();
    let hits = file_bytes_contain(&fx.db, &[secret, middle]);
    assert!(hits.is_empty(), "{hits:?}");
}

#[test]
#[ignore = "needs SUBAGENTS1 S2"]
fn t17_the_canary_is_absent_from_the_pane_text_and_ps() {
    let fx = Fx::new(store::now_secs());
    let now = store::now_secs();
    let secret = canary();
    let rec = fx.child("a-secret", &format!("rotate {secret} now"), now);
    assert!(fx.store.upsert_agent(&rec).unwrap());
    let clean = fx.child("a-clean", "Reel worker", now);
    assert!(fx.store.upsert_agent(&clean).unwrap());
    let Fx {
        home, repo, store, ..
    } = fx;
    drop(store);
    let bin = env!("CARGO_BIN_EXE_csr-engine");
    let mut seen = String::new();
    for page in ["main", "bridge"] {
        let png = home.join(format!("png-{page}"));
        let out = Command::new(bin)
            .env("HOME", &home)
            .env("CSR_COMPANION_CELL", "26x58")
            .args(["companion", "pane", "--repo"])
            .arg(&repo)
            .args([
                "--sid", LEAD, "--cols", "35", "--rows", "30", "--page", page, "--png",
            ])
            .arg(&png)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        for name in ["instrument-text.txt", "screen.txt"] {
            seen += &fs::read_to_string(png.join(name)).unwrap_or_default();
        }
    }
    for json in [false, true] {
        let mut cmd = Command::new(bin);
        cmd.current_dir(&repo)
            .env("HOME", &home)
            .args(["companion", "bridge", "ps"]);
        if json {
            cmd.arg("--json");
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success());
        seen += &String::from_utf8_lossy(&out.stdout);
    }
    assert!(
        seen.contains("Reel worker"),
        "control: the clean child must be drawn or listed"
    );
    assert!(
        !seen.contains("Q9w8E7r6"),
        "the canary reached the pane text or ps"
    );
}
