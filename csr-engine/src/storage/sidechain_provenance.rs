//! Lower-only maintenance for parent context discovered after child import.

use anyhow::Result;
use rusqlite::{params, Connection};

#[path = "relink_delta.rs"]
mod delta;
#[cfg(test)]
pub(crate) use delta::install_step;
pub(crate) use delta::{advance, advance_or_repair, drain_import, needs_relink};

/// Caller owns the transaction. Exact links are preferred; without a surviving
/// spawn receipt the whole parent context is a conservative lower-only fallback,
/// and never more than External: nothing shows who asked for that child.
pub(crate) fn relink(conn: &Connection) -> Result<usize> {
    let seeds:Vec<String>=conn.prepare("SELECT DISTINCT conversation_id FROM provenance_events WHERE parent_event_id IS NOT NULL UNION SELECT conversation_id FROM chunks WHERE is_sidechain=1")?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?;
    relink_conversations(conn, &seeds)
}

fn full_family(conn: &Connection, seeds: &[String]) -> Result<String> {
    let seeds = serde_json::to_string(seeds)?;
    let family:Vec<String>=conn.prepare("WITH RECURSIVE family(id) AS (SELECT value FROM json_each(?1) UNION SELECT c.conversation_id FROM family a JOIN chunk_provenance p ON p.source_conv_id=a.id JOIN chunks c ON c.id=p.chunk_id WHERE c.is_sidechain=1 AND c.conversation_id<>a.id UNION SELECT child.conversation_id FROM family a JOIN provenance_events parent ON parent.conversation_id=a.id JOIN provenance_events child ON child.parent_event_id=parent.event_id) SELECT id FROM family")?.query_map([seeds],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(serde_json::to_string(&family)?)
}

pub(crate) fn relink_conversations(conn: &Connection, seeds: &[String]) -> Result<usize> {
    repair_family(conn, full_family(conn, seeds)?)
}

fn repair_family(conn: &Connection, family: String) -> Result<usize> {
    let children:Vec<(String,String,Option<String>)>=conn.prepare("SELECT c.conversation_id,p.source_conv_id,(SELECT MIN(e.receipt_ref) FROM provenance_events e WHERE e.conversation_id=c.conversation_id AND e.receipt_kind='jsonl') FROM chunks c JOIN chunk_provenance p ON p.chunk_id=c.id WHERE c.conversation_id IN (SELECT value FROM json_each(?1)) AND c.is_sidechain=1 AND p.source_conv_id IS NOT NULL AND p.source_conv_id<>c.conversation_id GROUP BY c.conversation_id,p.source_conv_id")?.query_map([&family],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut total = 0;
    let bindings: Vec<_> = children
        .into_iter()
        .map(|(child, parent, receipt)| {
            let key = receipt
                .as_deref()
                .and_then(|r| r.rsplit_once("#byte=").map(|(path, _)| path))
                .and_then(|path| {
                    crate::import::sidechain_parent_message_key(std::path::Path::new(path))
                });
            (child, parent, key)
        })
        .collect();
    loop {
        let mut changed = 0;
        for (child, parent, key) in &bindings {
            let context = super::queries::parent_provenance_context(conn, parent, key.as_deref())?;
            changed+=conn.execute("UPDATE provenance_events SET trust_tier=MIN(trust_tier,?2),parent_event_id=COALESCE(parent_event_id,?3) WHERE conversation_id=?1 AND channel<>'user_confirmation' AND parent_event_id IS NULL AND (trust_tier>?2 OR ?3 IS NOT NULL)",params![child,context.floor.as_i64(),context.event_id])?;
        }
        changed+=conn.execute("UPDATE provenance_events AS child SET trust_tier=COALESCE((SELECT trust_tier FROM provenance_events parent WHERE parent.event_id=child.parent_event_id),0) WHERE conversation_id IN (SELECT value FROM json_each(?1)) AND parent_event_id IS NOT NULL AND channel<>'user_confirmation' AND trust_tier>COALESCE((SELECT trust_tier FROM provenance_events parent WHERE parent.event_id=child.parent_event_id),0)",[&family])?;
        total += changed;
        if changed == 0 {
            break;
        }
    }
    total+=conn.execute("UPDATE chunks SET min_trust=COALESCE((SELECT MIN(COALESCE(e.trust_tier,0)) FROM chunk_spans s LEFT JOIN provenance_events e USING(event_id) WHERE s.chunk_id=chunks.id),0) WHERE conversation_id IN (SELECT value FROM json_each(?1)) AND min_trust>0 AND min_trust>COALESCE((SELECT MIN(COALESCE(e.trust_tier,0)) FROM chunk_spans s LEFT JOIN provenance_events e USING(event_id) WHERE s.chunk_id=chunks.id),0)",[&family])?;
    // Only this family's chunks can have moved; lower from them, not the corpus.
    let family_chunks: Vec<String> = conn
        .prepare(
            "SELECT id FROM chunks WHERE conversation_id IN (SELECT value FROM json_each(?1))",
        )?
        .query_map([&family], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let seeds: Vec<(&str, &str)> = family_chunks
        .iter()
        .map(|id| ("chunk", id.as_str()))
        .collect();
    total += super::artifact_provenance::lower_from(conn, &seeds, &[])?;
    Ok(total)
}

/// Begin a transaction that takes the write lock now (`BEGIN IMMEDIATE`).
///
/// For a transaction that reads before it writes. A deferred one starts as a
/// read transaction, and its first write then upgrades it. If another
/// connection holds the write lock or has committed since the read began,
/// SQLite returns SQLITE_BUSY (or SQLITE_BUSY_SNAPSHOT in WAL mode) at once and
/// never calls the busy handler, because waiting could deadlock. `BEGIN
/// IMMEDIATE` has nothing to upgrade: it waits on `busy_timeout`, and once it
/// holds the lock no later statement in the transaction returns SQLITE_BUSY.
pub(crate) fn begin_immediate(conn: &Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
}

impl super::Storage {
    pub fn relink_conversation(&self, conversation_id: &str) -> Result<usize> {
        self.with_connection(|conn| {
            let tx = begin_immediate(conn)?;
            let changed = advance(&tx, &[conversation_id.into()])?;
            tx.commit()?;
            Ok(changed)
        })
    }
    pub fn relink_sidechains(&self) -> Result<usize> {
        self.with_connection(|conn| {
            let tx = begin_immediate(conn)?;
            let changed = relink(&tx)?;
            tx.commit()?;
            Ok(changed)
        })
    }
}

#[cfg(test)]
#[path = "relink_tests.rs"]
pub(crate) mod relink_tests;

#[cfg(test)]
mod tests {
    use crate::{
        provenance::{ProvenanceEvent, TrustTier},
        storage::{queries, Storage},
    };

    #[test]
    fn single_parent_evidence_write_lowers_child_artifacts_atomically() {
        use crate::provenance::{content_hash, ChunkEvidence, ChunkSpan};
        use crate::storage::artifact_provenance::ArtifactKind;
        for fail in [false, true] {
            let storage = Storage::open_memory().unwrap();
            let mut parent = ProvenanceEvent {
                event_id: "parent".into(),
                conversation_id: "parent".into(),
                message_key: "p".into(),
                seq: 0,
                channel: "user_message".into(),
                trust_tier: TrustTier::UserHistory,
                parent_event_id: None,
                receipt_kind: "jsonl".into(),
                receipt_ref: None,
                observed_at: "now".into(),
            };
            storage.with_connection(|conn| {
                for id in ["parent","child"] {
                    conn.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,min_trust) VALUES(?1,?1,'p','now','source',1,3)",[id])?;
                    let mut event=parent.clone();event.event_id=id.into();event.conversation_id=id.into();
                    if id=="child" {event.parent_event_id=Some("parent".into());}
                    queries::insert_provenance_event(conn,&event)?;
                    conn.execute("INSERT INTO chunk_spans(chunk_id,event_id,start_char,end_char,content_hash) VALUES(?1,?1,0,6,?2)",rusqlite::params![id,content_hash("source")])?;
                }
                Ok(())
            }).unwrap();
            storage
                .insert_derived_reflection(
                    "output",
                    "derived",
                    &[],
                    &[0.0; 4],
                    &storage.chunk_inputs("child").unwrap(),
                )
                .unwrap();
            if fail {
                storage.with_connection(|c|{c.execute_batch("CREATE TRIGGER fail_lower BEFORE UPDATE OF min_trust ON reflections WHEN NEW.min_trust<OLD.min_trust BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;Ok(())}).unwrap();
            }
            parent.trust_tier = TrustTier::External;
            let result = storage.replace_chunk_evidence(&ChunkEvidence {
                chunk_id: "parent".into(),
                events: vec![parent],
                spans: vec![ChunkSpan {
                    chunk_id: "parent".into(),
                    event_id: "parent".into(),
                    start_char: 0,
                    end_char: 6,
                    content_hash: content_hash("source"),
                }],
                min_trust: TrustTier::External,
                tool_result_share: Some(0.0),
            });
            assert_eq!(result.is_err(), fail);
            let expected = if fail {
                TrustTier::UserHistory
            } else {
                TrustTier::External
            };
            assert_eq!(storage.get_chunk_min_trust("parent").unwrap(), expected);
            assert_eq!(storage.get_chunk_min_trust("child").unwrap(), expected);
            assert_eq!(
                storage
                    .get_artifact_min_trust(ArtifactKind::Reflection, "output")
                    .unwrap(),
                expected
            );
        }
    }

    #[test]
    fn relinker_fallback_reaches_fixed_point_when_child_sorts_before_parent() {
        let storage = Storage::open_memory().unwrap();
        storage.with_connection(|conn| {
            for (id,tier) in [("root",TrustTier::External),("z-parent",TrustTier::UserHistory),("a-child",TrustTier::UserHistory)] {
                queries::insert_provenance_event(conn,&ProvenanceEvent {event_id:id.into(),conversation_id:id.into(),message_key:id.into(),seq:0,channel:"user_message".into(),trust_tier:tier,parent_event_id:None,receipt_kind:"jsonl".into(),receipt_ref:None,observed_at:"now".into()})?;
            }
            for (child,parent) in [("a-child","z-parent"),("z-parent","root")] {
                conn.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,is_sidechain,source) VALUES(?1,?1,'p','now','text',1,1,'sidechain')",[child])?;
                conn.execute("INSERT INTO chunk_provenance(chunk_id,author,source_conv_id) VALUES(?1,'user',?2)",rusqlite::params![child,parent])?;
            }
            super::relink(conn)?;
            assert_eq!(conn.query_row("SELECT trust_tier FROM provenance_events WHERE event_id='a-child'",[],|r|r.get::<_,i64>(0))?,1);
            assert_eq!(super::relink(conn)?,0);
            Ok(())
        }).unwrap();
    }

    /// Run `op` on a file-backed store while a second connection holds the
    /// write lock for about 400 ms. `op` must wait that out on the busy
    /// handler (5 s) and succeed. A transaction that reads first and then
    /// writes is upgraded read-to-write: SQLite returns SQLITE_BUSY at once
    /// and never calls the busy handler for that (sqlite.org lang_transaction,
    /// c3ref/busy_handler), which is how `csr-engine setup` died on a live DB.
    fn waits_for_concurrent_writer(
        prep: impl FnOnce(&Storage),
        op: impl FnOnce(&Storage) -> anyhow::Result<()>,
    ) {
        use rusqlite::{Connection, TransactionBehavior};
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("csr.db");
        let storage = Storage::open(&db).unwrap();
        prep(&storage);
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let mut other = Connection::open(&db).unwrap();
            other.busy_timeout(Duration::from_secs(5)).unwrap();
            let tx = other
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            held_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(400));
            tx.commit().unwrap();
        });
        held_rx.recv().unwrap();
        let started = Instant::now();
        let result = op(&storage);
        let waited = started.elapsed();
        writer.join().unwrap();
        result.unwrap_or_else(|e| panic!("failed after {waited:?} with the writer active: {e:#}"));
        assert!(
            waited >= Duration::from_millis(250),
            "returned in {waited:?}"
        );
    }

    #[test]
    fn rescope_waits_for_a_concurrent_writer() {
        // No chunks for the child: the already-correct branch, which reads and
        // then writes.
        waits_for_concurrent_writer(
            |_| {},
            |s| s.rescope_sidechain_conversation("agent-c", "p", "parent"),
        );
    }

    #[test]
    fn rescope_repair_branch_waits_for_a_concurrent_writer() {
        waits_for_concurrent_writer(
            |s| {
                s.with_connection(|c| {
                    c.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count) VALUES('agent-c','agent-c','old','now','x',1)", [])?;
                    Ok(())
                })
                .unwrap();
            },
            |s| s.rescope_sidechain_conversation("agent-c", "p", "parent"),
        );
    }

    /// One chunk `c1` with content `source`, and evidence for it (below).
    fn seed_chunk(s: &Storage) {
        s.with_connection(|c| {
            c.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,min_trust) VALUES('c1','c1','p','now','source',1,3)", [])?;
            Ok(())
        })
        .unwrap();
    }

    fn evidence_for_c1() -> crate::provenance::ChunkEvidence {
        use crate::provenance::{content_hash, ChunkEvidence, ChunkSpan};
        ChunkEvidence {
            chunk_id: "c1".into(),
            events: vec![ProvenanceEvent {
                event_id: "c1-e".into(),
                conversation_id: "c1".into(),
                message_key: "m".into(),
                seq: 0,
                channel: "user_message".into(),
                trust_tier: TrustTier::UserHistory,
                parent_event_id: None,
                receipt_kind: "jsonl".into(),
                receipt_ref: None,
                observed_at: "now".into(),
            }],
            spans: vec![ChunkSpan {
                chunk_id: "c1".into(),
                event_id: "c1-e".into(),
                start_char: 0,
                end_char: 6,
                content_hash: content_hash("source"),
            }],
            min_trust: TrustTier::UserHistory,
            tool_result_share: Some(0.0),
        }
    }

    // Each of these reads before its first write when handed this input.
    #[test]
    fn evidence_writer_waits_for_a_concurrent_writer() {
        waits_for_concurrent_writer(seed_chunk, |s| s.replace_chunk_evidence(&evidence_for_c1()));
    }

    #[test]
    fn backfill_evidence_writer_waits_for_a_concurrent_writer() {
        waits_for_concurrent_writer(seed_chunk, |s| {
            s.replace_backfill_evidence_batch(&[evidence_for_c1()])
                .map(|_| ())
        });
    }

    #[test]
    fn empty_evidence_batch_waits_for_a_concurrent_writer() {
        waits_for_concurrent_writer(|_| {}, |s| s.replace_chunk_evidence_batch(&[]));
    }

    #[test]
    fn relink_entry_points_wait_for_a_concurrent_writer() {
        waits_for_concurrent_writer(|_| {}, |s| s.relink_conversation("agent-c").map(|_| ()));
        waits_for_concurrent_writer(|_| {}, |s| s.relink_sidechains().map(|_| ()));
    }

    #[test]
    fn a_child_without_a_spawn_receipt_never_gets_user_authority() {
        let storage = Storage::open_memory().unwrap();
        storage
            .with_connection(|conn| {
                let context = |key| queries::parent_provenance_context(conn, "parent", key);
                assert_eq!(context(None)?.floor, TrustTier::Unknown, "no parent yet");
                queries::insert_provenance_event(
                    conn,
                    &ProvenanceEvent {
                        event_id: "typed".into(),
                        conversation_id: "parent".into(),
                        message_key: "typed".into(),
                        seq: 0,
                        channel: "user_message".into(),
                        trust_tier: TrustTier::UserHistory,
                        parent_event_id: None,
                        receipt_kind: "jsonl".into(),
                        receipt_ref: None,
                        observed_at: "2026-12-30T00:00:00Z".into(),
                    },
                )?;
                // The parent holds typed text only: it has no tool result to lower it.
                for key in [None, Some("another message")] {
                    let unlinked = context(key)?;
                    assert_eq!(unlinked.floor, TrustTier::External);
                    assert_eq!(unlinked.event_id, None);
                }
                let linked = context(Some("typed"))?;
                assert_eq!(linked.floor, TrustTier::UserHistory);
                assert_eq!(linked.event_id.as_deref(), Some("typed"));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn relinker_lowers_linked_children_and_never_raises_earlier_unknown() {
        let storage = Storage::open_memory().unwrap();
        storage
            .with_connection(|conn| {
                for (id, tier, parent) in [
                    ("parent", TrustTier::External, None),
                    ("child", TrustTier::UserHistory, Some("parent")),
                    ("early", TrustTier::Unknown, Some("parent")),
                    ("grandchild", TrustTier::UserHistory, Some("child")),
                ] {
                    queries::insert_provenance_event(
                        conn,
                        &ProvenanceEvent {
                            event_id: id.into(),
                            conversation_id: id.into(),
                            message_key: id.into(),
                            seq: 0,
                            channel: "user_message".into(),
                            trust_tier: tier,
                            parent_event_id: parent.map(str::to_string),
                            receipt_kind: "jsonl".into(),
                            receipt_ref: None,
                            observed_at: "2026-09-04T00:00:00Z".into(),
                        },
                    )?;
                }
                super::relink(conn)?;
                for (id, tier) in [("child", 1), ("early", 0), ("grandchild", 1)] {
                    assert_eq!(
                        conn.query_row(
                            "SELECT trust_tier FROM provenance_events WHERE event_id=?1",
                            [id],
                            |r| r.get::<_, i64>(0)
                        )?,
                        tier
                    );
                }
                conn.execute(
                    "UPDATE provenance_events SET trust_tier=3 WHERE event_id='parent'",
                    [],
                )?;
                assert_eq!(super::relink(conn)?, 0);
                Ok(())
            })
            .unwrap();
    }
}
