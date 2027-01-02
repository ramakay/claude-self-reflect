//! Subscription streams (`bridge_subscriptions`) and Tier 1 / Tier 2
//! mid-turn and Stop delivery guards on [`BridgeStore`].

use std::path::Path;

use anyhow::{bail, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use super::{
    clear_addressed_signal, has_pending_addressed_conn, is_chain_echo_for, load_deliveries,
    normalize_subscription_kinds, replay, row_to_item, row_to_session, scope, subscription_matches,
    BridgeStore, ItemView, Subscription, PIDLESS_IDLE_SECS,
};
use crate::bridge::item::{format_injection, BridgeItem, ItemKind, Trust};
use crate::bridge::MID_TURN_MAX_PER_TURN;

const CONTEXT_STATE_STALE_SECS: f64 = 600.0;

pub(super) fn manual_target(item: &BridgeItem, session: &super::SessionRecord) -> bool {
    item.origin.worktree == session.worktree
        && item.data["process"] == serde_json::json!([session.agent_pid, session.agent_started_at])
}

pub(super) fn manual_visible(
    conn: &rusqlite::Connection,
    item: &BridgeItem,
    session: &super::SessionRecord,
    now: f64,
    history: bool,
) -> bool {
    super::super::goals::lifecycle::current_item(conn, item, now, history) &&
    (item.data["manual_queue"] != true || (manual_target(item, session) && conn.query_row(
        "SELECT pushed_at IS NOT NULL FROM bridge_inbox WHERE recipient=?1 AND item_id=?2",
        params![session.session, item.id], |r| r.get::<_, bool>(0),
    ).unwrap_or(false)))
}

pub(super) const TARGETED_TO_SESSION_SQL: &str = "(i.to_session = ?1 OR (i.to_session IS NULL AND i.kind = 'decision' AND json_type(i.data, '$.notify_sessions') = 'array' AND EXISTS (SELECT 1 FROM json_each(i.data, '$.notify_sessions') WHERE value = ?1)))";

pub(super) fn render_lead_blockers_for_recipient(
    conn: &rusqlite::Connection,
    recipient: &str,
    items: &mut [BridgeItem],
) -> Result<()> {
    let guidance = super::super::independent::LEAD_TAKE_GUIDANCE;
    let mut blockers = items
        .iter_mut()
        .filter(|item| {
            item.kind == ItemKind::Blocker
                && item.trust == Trust::Observed
                && item.to.is_none()
                && item.data["auto_handoff"] == true
                && item.data["monitor"] == true
                && item.summary.ends_with(guidance)
        })
        .peekable();
    if blockers.peek().is_some() && super::presence::is_independent_conn(conn, recipient)? {
        for item in blockers {
            item.summary.truncate(item.summary.len() - guidance.len());
        }
    }
    Ok(())
}

pub(super) fn targets_session(item: &BridgeItem, recipient: &str) -> bool {
    item.to.as_deref() == Some(recipient)
        || (item.to.is_none()
            && item.kind == ItemKind::Decision
            && item
                .data
                .get("notify_sessions")
                .and_then(Value::as_array)
                .is_some_and(|list| list.iter().any(|entry| entry.as_str() == Some(recipient))))
}

/// SQL tail for a query over `bridge_inbox b` + `bridge_items i` whose `?3` is `now`: an item
/// addressed to a live child of its recipient (`to = parent`, `data.to_agent = child`) waits
/// for that child, so the parent's own tiers skip it. A finished, stale or unknown child hands
/// it back. `agent_delivery.rs` is the child's side.
pub(super) fn not_held_for_live_child() -> String {
    format!(
        "AND NOT EXISTS (SELECT 1 FROM bridge_agents a
            WHERE a.parent_session = i.to_session
              AND a.agent_id = json_extract(i.data, '$.to_agent')
              AND a.finished_at IS NULL AND a.last_seen > ?3 - {})",
        crate::bridge::agents::STALE_SECS
    )
}

pub(super) fn filter_live_context_state(
    conn: &rusqlite::Connection,
    candidates: Vec<BridgeItem>,
    now: f64,
) -> Result<Vec<BridgeItem>> {
    use std::collections::HashMap;
    let mut live_cache: HashMap<String, bool> = HashMap::new();
    let mut latest_seq: HashMap<String, i64> = HashMap::new();
    for item in &candidates {
        if item.kind != ItemKind::ContextState
            || (item.trust == Trust::Observed && item.data["local_weekly_gate"] == true)
        {
            continue;
        }
        if (now - item.observed_at) > CONTEXT_STATE_STALE_SECS {
            continue;
        }
        let origin = &item.origin.session;
        let is_live = if let Some(&cached) = live_cache.get(origin) {
            cached
        } else {
            let sess = conn
                .query_row(
                    "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                     FROM bridge_sessions WHERE session = ?1",
                    params![origin],
                    row_to_session,
                )
                .optional()?;
            let ok = sess.is_some_and(|s| {
                s.left_at.is_none()
                    && match s.agent_pid {
                        Some(pid) => scope::is_agent_process_alive(pid, s.agent_started_at),
                        None => (now - s.last_seen) <= PIDLESS_IDLE_SECS,
                    }
            });
            live_cache.insert(origin.clone(), ok);
            ok
        };
        if is_live {
            latest_seq
                .entry(origin.clone())
                .and_modify(|s| *s = (*s).max(item.seq))
                .or_insert(item.seq);
        }
    }
    Ok(candidates
        .into_iter()
        .filter(|item| super::super::goals::lifecycle::current_item(conn, item, now, false))
        .filter(|item| {
            if item.kind != ItemKind::ContextState
                || (item.trust == Trust::Observed && item.data["local_weekly_gate"] == true)
            {
                return true;
            }
            (now - item.observed_at) <= CONTEXT_STATE_STALE_SECS
                && live_cache.get(&item.origin.session) == Some(&true)
                && latest_seq.get(&item.origin.session) == Some(&item.seq)
        })
        .collect())
}

impl BridgeStore {
    pub(crate) fn current_goal_item(&self, item_id: &str, now: f64) -> bool {
        self.with_conn(|c| {
            Ok(super::load_item_by_id(c, item_id)?.is_some_and(|item| {
                super::super::goals::lifecycle::current_item(c, &item, now, false)
            }))
        })
        .unwrap_or(false)
    }
    pub(crate) fn addressed_receipt(&self, recipient: &str, item: &str) -> Result<(String, bool)> {
        self.with_conn(|conn| Ok(conn.query_row(
            "SELECT state, pushed_at IS NOT NULL FROM bridge_inbox WHERE recipient=?1 AND item_id=?2",
            params![recipient, item],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?))
    }

    /// Select pending items without marking them pushed.
    pub fn select_for_push(&self, recipient: &str, now: f64) -> Result<Vec<BridgeItem>> {
        self.select_prompt_items(recipient, now, false)
    }

    pub fn prepare_push(&self, recipient: &str, now: f64) -> Result<Option<(String, Vec<String>)>> {
        self.prepare_prompt_items(recipient, now, false)
    }

    /// A human's prompt can carry manual dream requests. Automated turns and briefs cannot.
    pub(crate) fn prepare_human_push(
        &self,
        recipient: &str,
        now: f64,
    ) -> Result<Option<(String, Vec<String>)>> {
        self.prepare_prompt_items(recipient, now, true)
    }

    fn prepare_prompt_items(
        &self,
        recipient: &str,
        now: f64,
        human: bool,
    ) -> Result<Option<(String, Vec<String>)>> {
        let items = self.select_prompt_items(recipient, now, human)?;
        Ok(format_injection(&items)
            .map(|text| (text, items.into_iter().map(|item| item.id).collect())))
    }

    /// Subscribe `subscriber_session` to items from `source_session` (for rubber-duck
    /// streams, e.g. `kinds = "all"`).
    pub fn subscribe(
        &self,
        subscriber_session: &str,
        source_session: &str,
        kinds: &str,
        since_seq: i64,
    ) -> Result<()> {
        let sub = subscriber_session.trim();
        let src = source_session.trim();
        if sub.is_empty() || src.is_empty() {
            bail!("subscriber_session and source_session must be non-empty");
        }
        if sub == src {
            bail!("a session cannot subscribe to itself");
        }
        let normalized = normalize_subscription_kinds(kinds)?;
        let since = since_seq.max(0);
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO bridge_subscriptions (subscriber_session, source_session, kinds, since_seq)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(subscriber_session, source_session) DO UPDATE SET
                    kinds = excluded.kinds,
                    since_seq = excluded.since_seq",
                params![sub, src, normalized, since],
            )?;
            Ok(())
        })
    }

    /// Remove a subscription row. Returns true when a row was deleted.
    pub fn unsubscribe(&self, subscriber_session: &str, source_session: &str) -> Result<bool> {
        self.with_conn(|conn| {
            let n = conn.execute(
                "DELETE FROM bridge_subscriptions
                 WHERE subscriber_session = ?1 AND source_session = ?2",
                params![subscriber_session, source_session],
            )?;
            Ok(n > 0)
        })
    }

    /// List all subscriptions owned by `subscriber_session`.
    pub fn subscriptions_for(&self, subscriber_session: &str) -> Result<Vec<Subscription>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT subscriber_session, source_session, kinds, since_seq
                 FROM bridge_subscriptions
                 WHERE subscriber_session = ?1
                 ORDER BY source_session ASC",
            )?;
            let rows = stmt
                .query_map(params![subscriber_session], |r| {
                    Ok(Subscription {
                        subscriber_session: r.get(0)?,
                        source_session: r.get(1)?,
                        kinds: r.get(2)?,
                        since_seq: r.get(3)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// Fast indexed check: true when at least one active, non-left, non-muted
    /// subscriber in the same room subscribes to `(source_session, kind)`.
    /// Hooks call this BEFORE building a `turn` body so no subscriber means
    /// zero extra I/O and zero `turn` rows written.
    pub fn has_subscriber(&self, source_session: &str, kind: ItemKind, now: f64) -> Result<bool> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT sub.kinds
                 FROM bridge_subscriptions sub
                 JOIN bridge_sessions sub_s ON sub_s.session = sub.subscriber_session
                 JOIN bridge_sessions src_s ON src_s.session = sub.source_session
                 WHERE sub.source_session = ?1
                   AND sub_s.room = src_s.room
                   AND sub_s.left_at IS NULL
                   AND (sub_s.muted_until IS NULL OR sub_s.muted_until <= ?2)",
            )?;
            let rows = stmt
                .query_map(params![source_session, now], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows.iter().any(|k| subscription_matches(k, kind)))
        })
    }

    /// Transfer all subscriptions following `old_source` to `new_source`
    /// (e.g., when Claude rotates session IDs on `/clear` or `claude -c`).
    pub fn rebind_subscription_source(&self, old_source: &str, new_source: &str) -> Result<usize> {
        if old_source == new_source || new_source.trim().is_empty() {
            return Ok(0);
        }
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut stmt = tx.prepare(
                "SELECT subscriber_session, kinds, since_seq
                 FROM bridge_subscriptions WHERE source_session = ?1",
            )?;
            let rows = stmt
                .query_map(params![old_source], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);
            let mut moved = 0usize;
            for (subscriber, kinds, since_seq) in rows {
                if subscriber == new_source {
                    continue;
                }
                tx.execute(
                    "INSERT INTO bridge_subscriptions (subscriber_session, source_session, kinds, since_seq)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(subscriber_session, source_session) DO UPDATE SET
                        kinds = excluded.kinds,
                        since_seq = MAX(bridge_subscriptions.since_seq, excluded.since_seq)",
                    params![subscriber, new_source, kinds, since_seq],
                )?;
                tx.execute(
                    "DELETE FROM bridge_subscriptions
                     WHERE subscriber_session = ?1 AND source_session = ?2",
                    params![subscriber, old_source],
                )?;
                moved += 1;
            }
            tx.commit()?;
            Ok(moved)
        })
    }

    /// Advance a subscription's `since_seq` watermark monotonically.
    pub fn advance_subscription(
        &self,
        subscriber_session: &str,
        source_session: &str,
        since_seq: i64,
    ) -> Result<bool> {
        self.with_conn(|conn| {
            let n = conn.execute(
                "UPDATE bridge_subscriptions
                 SET since_seq = MAX(since_seq, ?3)
                 WHERE subscriber_session = ?1 AND source_session = ?2",
                params![subscriber_session, source_session, since_seq],
            )?;
            Ok(n > 0)
        })
    }

    /// Pull unseen items from `source_session` matching `(subscriber_session, source_session)`'s
    /// subscription filter and `since_seq` watermark.
    pub fn pull_subscribed(
        &self,
        subscriber_session: &str,
        source_session: &str,
        limit: usize,
        now: f64,
    ) -> Result<Vec<ItemView>> {
        let limit = limit.clamp(1, 200);
        self.with_conn(|conn| {
            let Some(sess) = conn
                .query_row(
                    "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                     FROM bridge_sessions WHERE session = ?1",
                    params![subscriber_session],
                    row_to_session,
                )
                .optional()?
            else {
                return Ok(Vec::new());
            };
            if sess.left_at.is_some() || sess.muted_until.is_some_and(|u| u > now) {
                return Ok(Vec::new());
            }
            let Some((kinds, since_seq)) = conn
                .query_row(
                    "SELECT kinds, since_seq FROM bridge_subscriptions
                     WHERE subscriber_session = ?1 AND source_session = ?2",
                    params![subscriber_session, source_session],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )
                .optional()?
            else {
                return Ok(Vec::new());
            };

            let all = {
                let mut stmt = conn.prepare(
                    "SELECT seq, id, room, origin_session, origin_provider, kind,
                            summary, data, to_session, trust, chain, caused_by,
                            body_kind, body_bytes, observed_at, expires_at,
                            COALESCE(NULLIF(origin_worktree, ''), (SELECT s.worktree FROM bridge_sessions s WHERE s.session = bridge_items.origin_session), '')
                     FROM bridge_items
                     WHERE room = ?1
                       AND origin_session = ?2
                       AND seq > ?3
                       AND expires_at > ?4
                       AND (to_session IS NULL OR to_session = ?5)
                     ORDER BY seq ASC",
                )?;
                let rows = stmt
                    .query_map(
                        params![sess.room, source_session, since_seq, now, subscriber_session],
                        row_to_item,
                    )?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            };

            let mut filtered: Vec<BridgeItem> = all
                .into_iter()
                .filter(|item| !item.is_peer_reply())
                .filter(|item| subscription_matches(&kinds, item.kind))
                .filter(|item| !item.chain.iter().any(|h| h == subscriber_session))
                .take(limit)
                .collect();
            render_lead_blockers_for_recipient(conn, subscriber_session, &mut filtered)?;

            if !filtered.is_empty() {
                let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                for item in &filtered {
                    tx.execute(
                        "UPDATE bridge_inbox SET state = 'pulled'
                         WHERE recipient = ?1 AND item_id = ?2 AND state IN ('pending', 'pushed')",
                        params![subscriber_session, item.id],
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

    /// True when `recipient` has at least one pending addressed (`to = recipient`) item.
    pub fn has_pending_addressed(&self, recipient: &str, now: f64) -> Result<bool> {
        self.with_conn(|conn| has_pending_addressed_conn(conn, recipient, now))
    }

    /// Tier 1 (mid-turn): select at most 1 pending addressed (`to = recipient`) item
    /// for delivery inside a running turn (`PostToolUse` / `PreInvocation(n > 0)`),
    /// respecting the per-turn limit ([`MID_TURN_MAX_PER_TURN`] = 3).
    /// Does NOT mark `pushed`; caller must flush stdout first and call [`Self::mark_mid_turn_pushed`].
    pub fn prepare_mid_turn_push(
        &self,
        recipient: &str,
        turn_key: &str,
        now: f64,
    ) -> Result<Option<(String, String)>> {
        let item = self.with_conn(|conn| {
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
            if sess.left_at.is_some() || sess.muted_until.is_some_and(|u| u > now) {
                return Ok(None);
            }
            let used: i64 = conn
                .query_row(
                    "SELECT mid_turn_count FROM bridge_turn_guards
                     WHERE session = ?1 AND turn_key = ?2",
                    params![recipient, turn_key],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            if used >= MID_TURN_MAX_PER_TURN {
                return Ok(None);
            }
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
                   AND {}
                   AND i.kind != 'turn'
                   AND i.expires_at > ?3 AND {}
                   {}
                 ORDER BY i.seq ASC",
                TARGETED_TO_SESSION_SQL,
                replay::age_filter(conn, "?4")?,
                not_held_for_live_child()
            ))?;
            let candidates = stmt
                .query_map(params![recipient, sess.room, now, now - super::PUSH_WINDOW_SECS], row_to_item)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(candidates
                .into_iter()
                // A dream whose line the person must see goes with a prompt only.
                .find(|item| item.data["with_prompt"] != true && !is_chain_echo_for(item, recipient)
                    && super::super::goals::lifecycle::current_item(conn, item, now, false)))
        })?;
        let Some(item) = item else {
            return Ok(None);
        };
        let Some(text) = format_injection(std::slice::from_ref(&item)) else {
            return Ok(None);
        };
        Ok(Some((text, item.id)))
    }

    /// Commit a Tier 1 mid-turn delivery AFTER stdout flush succeeds: marks the
    /// inbox row `pushed`, increments the turn guard counter, and clears the
    /// fast signal file if no pending addressed items remain. A row that was
    /// acked between the writing and this mark stays acked and gets the time.
    pub fn mark_mid_turn_pushed(
        &self,
        recipient: &str,
        turn_key: &str,
        item_id: &str,
        keep: Option<&Path>,
        now: f64,
    ) -> Result<usize> {
        let (updated, more) = self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let updated = tx.execute(
                "UPDATE bridge_inbox SET state = iif(state = 'acked', state, 'pushed'), pushed_at = ?3
                 WHERE recipient = ?1 AND item_id = ?2
                   AND (state = 'pending' OR state = 'acked' AND pushed_at IS NULL)",
                params![recipient, item_id, now],
            )?;
            if updated > 0 {
                tx.execute(
                    "INSERT INTO bridge_turn_guards (session, turn_key, mid_turn_count, stop_blocks, updated_at)
                     VALUES (?1, ?2, 1, 0, ?3)
                     ON CONFLICT(session, turn_key) DO UPDATE SET
                        mid_turn_count = bridge_turn_guards.mid_turn_count + 1,
                        updated_at = excluded.updated_at",
                    params![recipient, turn_key, now],
                )?;
            }
            let more = has_pending_addressed_conn(&tx, recipient, now)?;
            tx.commit()?;
            Ok((updated, more))
        })?;
        if !more {
            if let Some(k) = keep {
                clear_addressed_signal(k, recipient);
            }
        }
        Ok(updated)
    }

    /// Tier 2 (Stop hook, urgent only): select at most 1 pending addressed item
    /// with `data.urgent == true`. Returns `None` when `stop_hook_active` is true
    /// or this turn has already blocked once.
    pub fn prepare_stop_urgent(
        &self,
        recipient: &str,
        turn_key: &str,
        stop_hook_active: bool,
        now: f64,
    ) -> Result<Option<(String, String)>> {
        Ok(self
            .prepare_stop_with_wait_candidates(recipient, turn_key, stop_hook_active, now, false)?
            .map(|(block, id, _)| (block, id)))
    }

    /// Codex can continue its turn for one wake candidate when no urgent item waits.
    pub(crate) fn prepare_stop_with_wait_candidates(
        &self,
        recipient: &str,
        turn_key: &str,
        stop_hook_active: bool,
        now: f64,
        allow_wait: bool,
    ) -> Result<Option<(String, String, bool)>> {
        if stop_hook_active {
            return Ok(None);
        }
        let item = self.with_conn(|conn| {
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
            if sess.left_at.is_some() || sess.muted_until.is_some_and(|u| u > now) {
                return Ok(None);
            }
            let blocked: i64 = conn
                .query_row(
                    "SELECT stop_blocks FROM bridge_turn_guards
                     WHERE session = ?1 AND turn_key = ?2",
                    params![recipient, turn_key],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            if blocked >= 1 {
                return Ok(None);
            }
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
                   AND {}
                   AND i.kind != 'turn'
                   AND i.expires_at > ?3 AND {}
                   {}
                 ORDER BY i.seq ASC",
                TARGETED_TO_SESSION_SQL,
                replay::age_filter(conn, "?4")?,
                not_held_for_live_child()
            ))?;
            let candidates = stmt
                .query_map(params![recipient, sess.room, now, now - super::PUSH_WINDOW_SECS], row_to_item)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let allow_wait = allow_wait && sess.provider == crate::bridge::item::Provider::Codex;
            if let Some(item) = candidates.into_iter().find(|item| {
                !is_chain_echo_for(item, recipient)
                    && item.data.get("urgent").and_then(Value::as_bool) == Some(true)
            }) {
                let answer = allow_wait && conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bridge_wait_candidates WHERE item_id = ?1)",
                    [&item.id], |r| r.get::<_, bool>(0),
                )?;
                return Ok(Some((item, answer, false)));
            }
            if !allow_wait {
                return Ok(None);
            }
            let Some(sent) = super::super::wake_wait::gap_candidate(conn, recipient, now, true)? else {
                return Ok(None);
            };
            let automatic = sent.item.data["urgent"] != true;
            if automatic && !super::super::herdr_wake::hourly_available(conn, recipient, now)? {
                return Ok(None);
            }
            Ok(Some((sent.item, true, automatic)))
        })?;
        let Some((item, answer, automatic)) = item else {
            return Ok(None);
        };
        let Some(mut text) = format_injection(std::slice::from_ref(&item)) else {
            return Ok(None);
        };
        if answer {
            text.insert_str(
                text.len() - crate::extraction::provenance::BRIDGE_SENTINEL.len(),
                "Pull it by ID and answer the sender.\n",
            );
        }
        Ok(Some((text, item.id, automatic)))
    }

    /// Commit a Tier 2 Stop-hook block AFTER stdout flush succeeds.
    pub fn mark_stop_blocked(
        &self,
        recipient: &str,
        turn_key: &str,
        item_id: &str,
        keep: Option<&Path>,
        now: f64,
    ) -> Result<usize> {
        self.mark_stop_blocked_with_wake(
            recipient,
            turn_key,
            item_id,
            keep,
            now,
            None::<fn() -> bool>,
        )
    }

    /// An automatic Stop delivery must reserve its quota before emitting the block.
    /// Holding the writer transaction through the flush prevents a concurrent wake
    /// from consuming the last slot. A failed flush leaves the claim and slot unused.
    pub(crate) fn mark_stop_blocked_with_wake(
        &self,
        recipient: &str,
        turn_key: &str,
        item_id: &str,
        keep: Option<&Path>,
        now: f64,
        automatic_emit: Option<impl FnOnce() -> bool>,
    ) -> Result<usize> {
        let (updated, more) = self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let automatic = automatic_emit.is_some();
            if let Some(emit) = automatic_emit {
                let blocked: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bridge_turn_guards
                     WHERE session = ?1 AND turn_key = ?2 AND stop_blocks >= 1)",
                    params![recipient, turn_key], |r| r.get(0),
                )?;
                if blocked || !super::super::herdr_wake::hourly_available(&tx, recipient, now)?
                    || super::super::wake_wait::gap_candidate(&tx, recipient, now, true)?
                        .is_none_or(|sent| sent.item.id != item_id)
                    || !emit()
                {
                    return Ok((0, true));
                }
            }
            let updated = tx.execute(
                "UPDATE bridge_inbox SET state = 'pushed', pushed_at = ?3
                 WHERE recipient = ?1 AND item_id = ?2 AND state = 'pending'",
                params![recipient, item_id, now],
            )?;
            if updated > 0 {
                tx.execute(
                    "INSERT INTO bridge_turn_guards (session, turn_key, mid_turn_count, stop_blocks, updated_at)
                     VALUES (?1, ?2, 0, 1, ?3)
                     ON CONFLICT(session, turn_key) DO UPDATE SET
                        stop_blocks = bridge_turn_guards.stop_blocks + 1,
                        updated_at = excluded.updated_at",
                    params![recipient, turn_key, now],
                )?;
                // A Codex Stop delivery consumes the wake claim without starting a new turn.
                let claimed = tx.execute(
                    "INSERT OR IGNORE INTO bridge_herdr_wakes
                         (item_id, room, recipient, provider, sent_at, turn_key, saw_hook)
                     SELECT i.id, i.room, s.session, s.provider, ?4, ?3, 1
                     FROM bridge_wait_candidates c
                     JOIN bridge_items i ON i.id = c.item_id
                     JOIN bridge_sessions s ON s.session = ?1 AND s.room = i.room
                     WHERE i.id = ?2 AND s.provider = 'codex' AND i.to_session = ?1",
                    params![recipient, item_id, turn_key, now],
                )?;
                if automatic {
                    anyhow::ensure!(claimed == 1, "automatic Stop claim was not recorded");
                    tx.execute("DELETE FROM bridge_auto_wake_times WHERE sent_at <= ?1", [now - 3600.])?;
                    tx.execute(
                        "INSERT INTO bridge_auto_wake_times (item_id, recipient, sent_at) VALUES (?1, ?2, ?3)",
                        params![item_id, recipient, now],
                    )?;
                }
            }
            let more = has_pending_addressed_conn(&tx, recipient, now)?;
            tx.commit()?;
            Ok((updated, more))
        })?;
        if !more {
            if let Some(k) = keep {
                clear_addressed_signal(k, recipient);
            }
        }
        Ok(updated)
    }

    /// Select the one pending item addressed to child `agent` of `parent` (`to = parent`,
    /// `data.to_agent = agent`) for delivery into the child's turn. `None` when the parent
    /// left or is muted, the child's run budget (`max_per_run`, guard key `agent:<id>`) is
    /// spent, or nothing qualifies. An item the child itself published (`data.agent`) and an
    /// echo (the parent is in its `chain`) never qualify. Does NOT mark `pushed`: flush
    /// first, then [`Self::mark_mid_turn_pushed`] with `agent_delivery::guard_key(agent)`.
    pub(crate) fn prepare_child_push(
        &self,
        parent: &str,
        agent: &str,
        max_per_run: i64,
        now: f64,
    ) -> Result<Option<(String, String)>> {
        let item = self.with_conn(|conn| {
            let Some(sess) = conn
                .query_row(
                    "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
                     FROM bridge_sessions WHERE session = ?1",
                    params![parent],
                    row_to_session,
                )
                .optional()?
            else {
                return Ok(None);
            };
            if sess.left_at.is_some() || sess.muted_until.is_some_and(|u| u > now) {
                return Ok(None);
            }
            let used: i64 = conn
                .query_row(
                    "SELECT mid_turn_count FROM bridge_turn_guards
                     WHERE session = ?1 AND turn_key = ?2",
                    params![parent, crate::bridge::agent_delivery::guard_key(agent)],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            if used >= max_per_run {
                return Ok(None);
            }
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
                   AND i.to_session = ?1
                   AND json_extract(i.data, '$.to_agent') = ?5
                   AND i.kind != 'turn'
                   AND i.expires_at > ?3 AND {}
                 ORDER BY i.seq ASC",
                replay::age_filter(conn, "?4")?,
            ))?;
            let candidates = stmt
                .query_map(
                    params![parent, sess.room, now, now - super::PUSH_WINDOW_SECS, agent],
                    row_to_item,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(candidates.into_iter().find(|item| {
                !is_chain_echo_for(item, parent)
                    && item.origin.session != parent
                    && item.data.get("agent").is_none()
            }))
        })?;
        let Some(item) = item else {
            return Ok(None);
        };
        let Some(text) = format_injection(std::slice::from_ref(&item)) else {
            return Ok(None);
        };
        Ok(Some((text, item.id)))
    }

    /// True while child `agent` of `parent` has a pending item addressed to it and run budget
    /// left: the child's marker stays until this is false.
    pub(crate) fn child_backlog(
        &self,
        parent: &str,
        agent: &str,
        max_per_run: i64,
        now: f64,
    ) -> Result<bool> {
        self.with_conn(|conn| {
            let used: i64 = conn
                .query_row(
                    "SELECT mid_turn_count FROM bridge_turn_guards
                     WHERE session = ?1 AND turn_key = ?2",
                    params![parent, crate::bridge::agent_delivery::guard_key(agent)],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            if used >= max_per_run {
                return Ok(false);
            }
            let found: Option<i64> = conn
                .query_row(
                    &format!(
                        "SELECT 1 FROM bridge_inbox b
                     JOIN bridge_items i ON i.id = b.item_id
                     WHERE b.recipient = ?1 AND b.state = 'pending'
                       AND i.to_session = ?1
                       AND json_extract(i.data, '$.to_agent') = ?2
                       AND i.kind != 'turn'
                       AND i.expires_at > ?3 AND {}
                     LIMIT 1",
                        replay::age_filter(conn, "?4")?
                    ),
                    params![parent, agent, now, now - super::PUSH_WINDOW_SECS],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(found.is_some())
        })
    }

    /// Count of recorded Tier 2 Stop blocks (across all sessions or one session).
    pub fn total_stop_blocks(&self, session: Option<&str>) -> Result<i64> {
        self.with_conn(|conn| {
            let count: i64 = match session {
                Some(s) => conn.query_row(
                    "SELECT COALESCE(SUM(stop_blocks), 0) FROM bridge_turn_guards WHERE session = ?1",
                    params![s],
                    |r| r.get(0),
                )?,
                None => conn.query_row(
                    "SELECT COALESCE(SUM(stop_blocks), 0) FROM bridge_turn_guards",
                    [],
                    |r| r.get(0),
                )?,
            };
            Ok(count)
        })
    }
}
