//! Short-lived provenance for exact CSR prompts sent through Herdr.

use rusqlite::params;

use super::{
    item::Origin,
    store::{BridgeStore, PublishOutcome},
};

const PREFIX: &str = "CSR bridge item ";
const SUFFIX: &str = " is pending. Pull it by ID.";
const MAX_AGE: f64 = 120.;

pub(super) enum Observation<'a> {
    Hook(Option<&'a str>),
    Rollout(&'a str),
}

pub(super) fn register(
    db: &BridgeStore,
    sent: &PublishOutcome,
    recipient: &str,
    provider: super::item::Provider,
    now: f64,
) -> anyhow::Result<Option<String>> {
    db.with_conn(|conn| {
        let wrote = conn.execute(
            "INSERT OR IGNORE INTO bridge_herdr_wakes (item_id, room, recipient, provider, sent_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                sent.item.id,
                sent.item.room,
                recipient,
                provider.as_str(),
                now
            ],
        )?;
        Ok((wrote == 1).then(|| format!("{PREFIX}{}{SUFFIX}", sent.item.id)))
    })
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
    let Some(id) = prompt
        .and_then(|text| text.strip_prefix(PREFIX)?.strip_suffix(SUFFIX))
        .filter(|id| {
            id.strip_prefix("b1_").is_some_and(|hex| {
                hex.len() == 16
                    && hex
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            })
        })
    else {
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
