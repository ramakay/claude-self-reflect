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
use csr_engine::bridge::claude::deliver_mid_turn_at;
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
