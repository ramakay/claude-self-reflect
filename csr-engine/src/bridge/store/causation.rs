use anyhow::{bail, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::bridge::MAX_CHAIN_LEN;

pub(super) fn migrate(conn: &mut Connection) -> Result<()> {
    const HAS_DEPTH: &str =
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bridge_items') WHERE name='causal_depth')";
    if !conn.query_row(HAS_DEPTH, [], |row| row.get::<_, bool>(0))? {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.query_row(HAS_DEPTH, [], |row| row.get::<_, bool>(0))? {
            tx.execute_batch(
                "ALTER TABLE bridge_items ADD COLUMN causal_depth INTEGER NOT NULL DEFAULT 0",
            )?;
        }
        tx.commit()?;
    }
    Ok(())
}

/// The delivery chain tracks distinct sessions. Depth tracks items and survives
/// retention of individual ancestors, so alternating replies still have a cap.
pub(super) fn resolve(
    conn: &Connection,
    id: &str,
    room: &str,
    origin: &str,
    parent: Option<&str>,
) -> Result<(Vec<String>, usize)> {
    let mut chain = vec![origin.to_owned()];
    let mut parent = parent.map(str::to_owned);
    let mut distance = 0usize;
    let mut depth = 1;
    while let Some(parent_id) = parent {
        if parent_id == id {
            bail!("echo loop rejected: item is in its own causal ancestry");
        }
        let row = conn
            .query_row(
                "SELECT origin_session, chain, caused_by, causal_depth
                 FROM bridge_items WHERE id = ?1 AND room = ?2",
                (&parent_id, room),
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, u32>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((author, raw_chain, next, stored_depth)) = row else {
            break;
        };
        if distance == 0 && author == origin {
            bail!("echo loop rejected: origin session authored the immediate parent");
        }
        let parent_chain: Vec<String> = serde_json::from_str(&raw_chain)?;
        distance += 1;
        depth = depth.max(distance.saturating_add((stored_depth as usize).max(parent_chain.len())));
        if depth > MAX_CHAIN_LEN {
            bail!("echo hop limit exceeded: {depth} items in the causal chain");
        }
        if distance == 1 {
            chain.extend(parent_chain.into_iter().filter(|hop| hop != origin));
        }
        parent = next;
    }
    Ok((chain, depth))
}
