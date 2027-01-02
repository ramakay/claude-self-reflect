//! Lower-only maintenance for parent context discovered after child import.

use anyhow::Result;
use rusqlite::{params, Connection};

#[path = "relink_delta.rs"]
mod delta;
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
}
