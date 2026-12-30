use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};

use super::{BridgeItem, ItemKind, Result};
use crate::search::decay::{apply_decay, apply_tad, DecayConfig, RetrievalEvent, SessionOutcome};

#[derive(Default)]
pub(crate) struct PullOptions<'a> {
    pub since_seq: Option<i64>,
    pub kinds: Option<&'a [ItemKind]>,
    pub limit: usize,
    pub since: Option<f64>,
    pub before: Option<f64>,
    pub thread: Option<&'a str>,
    /// MCP settles replay only for entries that fit its final response.
    pub defer_replays: bool,
    /// Set for a default pull: the caller's addressed notes move to the front,
    /// and the cell receives how many did.
    pub addressed_first: Option<&'a Cell<usize>>,
}

impl PullOptions<'_> {
    pub(super) fn opens_history(&self) -> bool {
        self.since.is_some() || self.before.is_some() || self.thread.is_some()
    }
}

/// The page is cut at its limit, so move up to `max` notes that are addressed to
/// the caller and not acknowledged to the front, newest first. All other notes keep
/// their order, which the sequence cursor counts on. Returns how many moved.
pub(super) fn addressed_first(
    conn: &Connection,
    recipient: &str,
    items: &mut [BridgeItem],
    max: usize,
) -> Result<usize> {
    let mut stmt =
        conn.prepare("SELECT item_id FROM bridge_inbox WHERE recipient = ?1 AND state = 'acked'")?;
    let acked = stmt
        .query_map([recipient], |row| row.get(0))?
        .collect::<rusqlite::Result<HashSet<String>>>()?;
    let mut mine: Vec<i64> = items
        .iter()
        .filter(|item| item.to.as_deref() == Some(recipient) && !acked.contains(&item.id))
        .map(|item| item.seq)
        .collect();
    mine.sort_unstable_by(|a, b| b.cmp(a));
    mine.truncate(max);
    // A stable sort: the notes that do not move share one key.
    items.sort_by_key(|item| match mine.contains(&item.seq) {
        true => (0, -item.seq),
        false => (1, 0),
    });
    Ok(mine.len())
}

fn utc(seconds: f64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis((seconds * 1000.) as i64).unwrap_or(DateTime::UNIX_EPOCH)
}

/// Rank both the historical pull and the pane with the search half-life. A
/// visible, later reply or thread event by another session is evidence of use.
pub(super) fn rank(
    conn: &Connection,
    room: &str,
    viewer: Option<&str>,
    items: &mut [BridgeItem],
    now: f64,
) -> Result<()> {
    if items.len() < 2 {
        return Ok(());
    }
    let oldest = items.iter().map(|i| i.observed_at).fold(now, f64::min);
    let candidates: HashMap<_, _> = items.iter().map(|i| (i.id.as_str(), i)).collect();
    let mut events = HashMap::<&str, Vec<RetrievalEvent>>::new();
    let mut stmt = conn.prepare(
        "SELECT caused_by, CASE WHEN json_type(data, '$.thread') = 'text'
                                THEN json_extract(data, '$.thread') END, origin_session, observed_at
         FROM bridge_items
         WHERE room = ?1 AND observed_at > ?2 AND observed_at <= ?3
           AND expires_at > ?3
           AND (caused_by IS NOT NULL OR json_type(data, '$.thread') = 'text')
           AND (?4 IS NULL OR to_session IS NULL OR to_session = ?4 OR origin_session = ?4)
           AND (kind != 'turn' OR json_extract(data, '$.channel') = 'peer_reply')",
    )?;
    let mut rows = stmt.query(params![room, oldest, now, viewer])?;
    while let Some(row) = rows.next()? {
        let parent: Option<String> = row.get(0)?;
        let thread: Option<String> = row.get(1)?;
        let author: String = row.get(2)?;
        let at: f64 = row.get(3)?;
        let distinct_thread = thread
            .as_deref()
            .filter(|id| Some(*id) != parent.as_deref());
        for id in parent.as_deref().into_iter().chain(distinct_thread) {
            if let Some(item) = candidates.get(id) {
                if item.origin.session != author && item.observed_at < at {
                    events
                        .entry(item.id.as_str())
                        .or_default()
                        .push(RetrievalEvent {
                            retrieved_at: utc(at),
                            session_outcome: SessionOutcome::Success,
                        });
                }
            }
        }
    }
    let now = utc(now);
    let config = DecayConfig::for_search();
    let scores: HashMap<_, _> = items
        .iter()
        .map(|item| {
            let at = utc(item.observed_at);
            let score = match events.get(item.id.as_str()) {
                Some(events) => apply_tad(1., &at, &now, events, &config),
                None => apply_decay(
                    1.,
                    &at,
                    &now,
                    Some(config.decay_weight),
                    Some(config.base_half_life_days),
                ),
            };
            (item.seq, score)
        })
        .collect();
    items.sort_unstable_by(|a, b| {
        scores[&b.seq]
            .total_cmp(&scores[&a.seq])
            .then_with(|| b.seq.cmp(&a.seq))
    });
    Ok(())
}
