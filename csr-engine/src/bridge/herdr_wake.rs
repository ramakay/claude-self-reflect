//! Once-only claims and short-lived turn provenance for exact CSR wake prompts.

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::{
    item::Origin,
    store::{BridgeStore, PublishOutcome},
};

const PREFIX: &str = "CSR bridge item ";
const SUFFIX: &str = " is pending. Pull it by ID.";
const ANSWER_SUFFIX: &str = " is pending. Pull it by ID and answer the sender.";
const MAX_AGE: f64 = 120.;

pub(super) fn migrate(conn: &mut Connection) -> anyhow::Result<()> {
    // Item retention can delete the provenance row before the hour is over.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bridge_auto_wake_times (
             item_id TEXT PRIMARY KEY, recipient TEXT NOT NULL, sent_at REAL NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_bridge_auto_wake_recipient
             ON bridge_auto_wake_times(recipient, sent_at);",
    )?;
    Ok(())
}

pub(super) enum Observation<'a> {
    Hook(Option<&'a str>),
    Rollout(&'a str),
}

#[derive(Clone, Copy)]
pub(super) enum Claim {
    Automatic,
    AutomaticOwnProcess,
    ManualHerdr,
    ManualQueue,
}

pub(crate) fn wake_id(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(PREFIX)?;
    let id = rest
        .strip_suffix(SUFFIX)
        .or_else(|| rest.strip_suffix(ANSWER_SUFFIX))?;
    let hex = id.strip_prefix("b1_")?;
    (hex.len() == 16
        && hex
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))
    .then_some(id)
}

pub(super) fn pointer(sent: &PublishOutcome) -> String {
    let suffix = if super::native_wake::automatic_candidate(sent) {
        ANSWER_SUFFIX
    } else {
        SUFFIX
    };
    format!("{PREFIX}{}{suffix}", sent.item.id)
}

pub(super) fn hourly_available(
    conn: &Connection,
    recipient: &str,
    now: f64,
) -> anyhow::Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bridge_auto_wake_times WHERE recipient = ?1 AND sent_at > ?2",
        params![recipient, now - 3600.],
        |r| r.get(0),
    )?;
    Ok(count < 6)
}

pub(super) fn register(
    keep: &std::path::Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    recipient: &str,
    provider: super::item::Provider,
    now: f64,
    claim: Claim,
) -> Result<String, &'static str> {
    let automatic = matches!(claim, Claim::Automatic | Claim::AutomaticOwnProcess);
    let allow_reaped = matches!(claim, Claim::ManualHerdr);
    if !super::scope::is_provider_enabled(keep, provider) {
        return Err("wake_unavailable");
    }
    if automatic && !super::wake_setting::enabled(keep) {
        return Err("auto_wake_off");
    }
    db.with_conn(|conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let claimed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM bridge_herdr_wakes WHERE item_id = ?1)",
            [&sent.item.id], |r| r.get(0),
        )?;
        if claimed {
            return Ok(Err("already_woken"));
        }
        if matches!(claim, Claim::AutomaticOwnProcess) {
            // Without a loaded server thread, the turn ledger is our busy signal.
            let busy: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM bridge_turns
                 WHERE room = ?1 AND session = ?2 AND started_at IS NOT NULL AND ended_at IS NULL)",
                params![sent.item.room, recipient], |r| r.get(0),
            )?;
            if busy {
                return Ok(Err("target_not_idle"));
            }
        }
        if automatic {
            tx.execute("DELETE FROM bridge_auto_wake_times WHERE sent_at <= ?1", [now - 3600.])?;
            if !hourly_available(&tx, recipient, now)? {
                return Ok(Err("hourly_wake_limit"));
            }
        }
        let process = tx.query_row(
            "SELECT agent_pid, agent_started_at, left_at, reaped FROM bridge_sessions WHERE session = ?1",
            [recipient],
            |r| Ok((r.get::<_, Option<u32>>(0)?, r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<f64>>(2)?, r.get::<_, bool>(3)?)),
        ).optional()?;
        if process.is_some_and(|(pid, start, left, reaped)| {
            !(allow_reaped && left.is_some() && reaped)
                && pid.is_some_and(|pid| !super::scope::is_agent_process_alive(pid, start))
        }) {
            return Ok(Err("no_active_pending_delivery"));
        }
        let wrote = tx.execute(
            "INSERT INTO bridge_herdr_wakes (item_id, room, recipient, provider, sent_at)
             SELECT ?1, ?2, ?3, ?4, ?5
             WHERE EXISTS (
                 SELECT 1 FROM bridge_sessions s
                 LEFT JOIN bridge_inbox b ON b.recipient = s.session AND b.item_id = ?1
                 JOIN bridge_items i ON i.id = ?1
                 WHERE s.session = ?3 AND s.room = ?2 AND s.provider = ?4
                   AND (s.muted_until IS NULL OR s.muted_until <= ?5)
                   AND i.expires_at > ?5
                   AND ((s.left_at IS NULL AND b.state = 'pending'
                         AND (s.agent_pid IS NOT NULL OR s.last_seen >= ?6))
                     OR (?7 AND s.left_at IS NOT NULL AND s.reaped = 1 AND b.item_id IS NULL))
             )",
            params![
                sent.item.id,
                sent.item.room,
                recipient,
                provider.as_str(),
                now,
                now - super::store::PIDLESS_IDLE_SECS,
                allow_reaped
            ],
        )?;
        if wrote == 1 && automatic {
            tx.execute(
                "INSERT INTO bridge_auto_wake_times (item_id, recipient, sent_at) VALUES (?1, ?2, ?3)",
                params![sent.item.id, recipient, now],
            )?;
        }
        tx.commit()?;
        Ok(if wrote == 1 {
            Ok(pointer(sent))
        } else {
            Err("no_pending_idle_delivery")
        })
    })
    .unwrap_or(Err("wake_provenance_unavailable"))
}

/// One registered wake belongs to one turn. The Codex tail and hook can observe it in either
/// order. Only the first hook can claim it without a native turn key.
pub(super) fn matches_turn(
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    observation: Observation<'_>,
    prompt: Option<&str>,
    now: f64,
) -> bool {
    let Some(id) = prompt.and_then(wake_id) else {
        return false;
    };
    let (turn, from_hook) = match observation {
        Observation::Hook(turn) => (turn, true),
        Observation::Rollout(turn) => (Some(turn), false),
    };
    db.with_conn(|conn| {
        let matched = conn.execute(
            "UPDATE bridge_herdr_wakes SET turn_key = COALESCE(turn_key, ?5),
                 saw_hook = (saw_hook OR ?8)
             WHERE item_id = ?1 AND room = ?2 AND recipient = ?3 AND provider = ?4
               AND sent_at BETWEEN ?7 AND ?6
               AND ((?5 IS NULL AND ?8 AND saw_hook = 0)
                 OR (?5 IS NOT NULL AND
                   (turn_key = ?5 OR (turn_key IS NULL AND (NOT ?8 OR saw_hook = 0)))))",
            params![
                id,
                room,
                origin.session,
                origin.provider.as_str(),
                turn,
                now,
                now - MAX_AGE,
                from_hook
            ],
        )?;
        Ok(matched == 1)
    })
    .unwrap_or(false)
}
