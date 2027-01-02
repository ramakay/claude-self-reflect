//! Journal v4 Phase 5 — the **delivery** side of dreaming: what has been
//! shown to the user, on which channel, and what is still unseen.
//!
//! Three channels deliver dreams outside the journal page (locked decision 6):
//! the statusline badge, the SessionStart recap clause, and the prompt-time
//! match. The first is a count; the other two show ONE dream each and must
//! not repeat themselves, so both record what they showed here.
//!
//! # What identifies a dream on a delivery channel
//!
//! A [`conclusion_id`]: the first 16 hex of
//! `sha256(project ‖ file ‖ symbol ‖ verdict ‖ receipt_oid)`. It is derived
//! entirely from the stored evidence tuple, so the same conclusion keeps the
//! same id across passes, and a conclusion whose receipt changes is a
//! different conclusion — which it is. This is deliberately NOT
//! `dream_clusters`'s cluster id: the cluster feed parses every v2 episode to
//! build a cluster, which is far too much work for a hook or a statusline,
//! and the delivery channels only ever name a single conclusion anyway.
//!
//! # Honesty rules encoded here
//!
//! * A conclusion with **no receipt** is never a delivery candidate. The
//!   receipt is what makes the clause quotable at all.
//! * The badge count is a **measured baseline** written by a pass that
//!   actually ran, minus deliveries actually recorded since. When no pass has
//!   ever written a baseline, [`badge_unread`] returns `None` and the
//!   statusline drops the segment — it never renders `0`, which would claim
//!   "nothing new" on evidence nobody gathered.
//! * The badge counts **dreams, in the unit the journal page lists them**:
//!   active consequence clusters whose receipt-bearing conclusion was never
//!   delivered. It used to count every receipted per-symbol verdict across
//!   every project — 12,326 on a corpus whose journal page showed 6 dreams,
//!   growing ~10x faster than the one-per-session channels could drain it.
//!   A number the reader cannot find at the URL printed next to it is not a
//!   badge.
//! * A delivery row proves the user was shown something. Its absence proves
//!   nothing, so nothing is ever inferred from it beyond "do not repeat".

use anyhow::Result;
use rusqlite::{params, Connection};

use super::witness_verdicts::LIVE_EVENT_FLOOR_SQL;
use sha2::{Digest, Sha256};

use super::Storage;

/// `meta` key: number of unread dreams counted by the last pass. Kept for
/// `status` consumers; the arithmetic runs on [`META_BADGE_IDS`].
pub const META_BADGE_TOTAL: &str = "dream_badge_total";
/// `meta` key: JSON array of the conclusion ids behind [`META_BADGE_TOTAL`],
/// bounded by the journal's active-cluster cap. Its presence is also the
/// unit marker: a baseline written before the badge counted dreams has a
/// total but no id list, and [`badge_unread`] refuses to render it.
pub const META_BADGE_IDS: &str = "dream_badge_ids";
/// `meta` key: RFC3339 timestamp of the pass that wrote
/// [`META_BADGE_TOTAL`] — reported by `status` so the badge can say *when*
/// it was measured. It is never used for the arithmetic itself: unread is
/// "which of the measured ids still have no delivery row", which needs no
/// timestamp and cannot double-count a delivery written in the same second
/// as the baseline.
pub const META_BADGE_AT: &str = "dream_badge_at";

/// Which surface showed a dream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryChannel {
    /// The SessionStart recap paragraph's dream clause.
    Recap,
    /// The UserPromptSubmit symbol/file match.
    Prompt,
}

impl DeliveryChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryChannel::Recap => "recap",
            DeliveryChannel::Prompt => "prompt",
        }
    }
}

/// One conclusion, ready to be named on a delivery channel. Every field is
/// copied from a stored row; nothing here is composed or inferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DreamHeadline {
    pub id: String,
    pub project: String,
    pub file: String,
    pub symbol: Option<String>,
    pub verdict: String,
    /// Never empty — a headline without a receipt is not constructed.
    pub receipt_oid: String,
    /// When the change happened: the receipt commit's committer time (RFC 3339
    /// in the committer's own offset) when the event recorded it, else when the dreamer recorded the event
    /// (`witness_verdicts.created_at`). Presentation only: list order is the
    /// recorded time, see [`receipted_conclusions`].
    pub witnessed_at: String,
    /// `YYYY-MM-DD` slice of `witnessed_at`, or the whole value when it is
    /// shorter. Presentation only.
    pub witnessed_date: String,
}

impl DreamHeadline {
    /// What the conclusion is about: the symbol when there is one, else the
    /// file's basename. Never a fabricated label.
    pub fn label(&self) -> &str {
        match self.symbol.as_deref() {
            Some(symbol) if !symbol.trim().is_empty() => symbol,
            _ => self.file.rsplit('/').next().unwrap_or(&self.file),
        }
    }

    /// [`DreamHeadline::label`] said with where it lives, so it can be found:
    /// `send in pane/kitty.rs` for a symbol, the file alone when there is no
    /// symbol. The file is its last two path components: the stored path is
    /// often absolute, and a recap line does not carry a home directory.
    /// Never a bare one-word symbol.
    pub fn qualified_label(&self) -> String {
        let file = short_path(self.file.trim());
        match self.symbol.as_deref().map(str::trim) {
            Some(symbol) if !symbol.is_empty() && !file.is_empty() => {
                format!("{symbol} in {file}")
            }
            Some(symbol) if !symbol.is_empty() => symbol.to_string(),
            _ if !file.is_empty() => file,
            _ => self.label().to_string(),
        }
    }

    /// Plain-English phrasing of the stored verdict. Unknown verdicts are
    /// passed through verbatim rather than mapped to a guess.
    pub fn verdict_phrase(&self) -> &str {
        match self.verdict.as_str() {
            "anchor_obsolete" => "went stale",
            "superseded_by" => "was superseded",
            "anchor_reinstated" => "was reinstated",
            other => other,
        }
    }
}

/// The last two components of a path: `/a/b/src/pane/kitty.rs` is
/// `pane/kitty.rs`, `kitty.rs` stays `kitty.rs`.
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    match parts.len() {
        0 => String::new(),
        1 => parts[0].to_string(),
        n => format!("{}/{}", parts[n - 2], parts[n - 1]),
    }
}

/// `sha256(project ‖ file ‖ symbol ‖ verdict ‖ receipt_oid)`, first 16 hex.
pub fn conclusion_id(
    project: &str,
    file: &str,
    symbol: Option<&str>,
    verdict: &str,
    receipt_oid: &str,
) -> String {
    let mut hasher = Sha256::new();
    for part in [project, file, symbol.unwrap_or(""), verdict, receipt_oid] {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    hasher
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn date_of(timestamp: &str) -> String {
    timestamp.chars().take(10).collect()
}

fn headline_from_parts(
    project: String,
    file: String,
    symbol: Option<String>,
    verdict: String,
    receipt_oid: String,
    witnessed_at: String,
) -> Option<DreamHeadline> {
    if receipt_oid.trim().is_empty() {
        return None;
    }
    Some(DreamHeadline {
        id: conclusion_id(
            &project,
            &file,
            symbol.as_deref(),
            &verdict,
            receipt_oid.trim(),
        ),
        witnessed_date: date_of(&witnessed_at),
        project,
        file,
        symbol,
        verdict,
        receipt_oid: receipt_oid.trim().to_string(),
        witnessed_at,
    })
}

/// Every receipt-bearing CURRENT conclusion for `project`, newest witnessed
/// first. Only each witness's LATEST live event is considered: a witness
/// whose latest event is `anchor_reinstated` no longer surfaces its earlier
/// `anchor_obsolete` — delivery shows what is true now, not the history.
/// Adverse verdicts (`anchor_obsolete`, `superseded_by`) sort ahead of
/// restorative ones at equal date, mirroring `dream_clusters`'s tier 2 —
/// this is the same priority order, applied to a single row rather than a
/// cluster.
pub fn receipted_conclusions(conn: &Connection, project: &str) -> Result<Vec<DreamHeadline>> {
    // `learned_at` (when the dreamer recorded it) orders the list, so fresh
    // conclusions surface first; `committed_at` (when the receipt commit was
    // made, NULL for events written before that was recorded) is what the
    // headline DISPLAYS.
    let mut stmt = conn.prepare(&format!(
        "SELECT l.file, l.symbol, v.verdict, v.receipt_oid,
                MAX(v.created_at) AS learned_at,
                MAX(v.receipt_committed_at) AS committed_at
         FROM witness_verdicts v
         JOIN witness_ledger l ON l.id = v.witness_id
         WHERE l.project = ?1
           AND v.id > {LIVE_EVENT_FLOOR_SQL}
           AND v.id = (SELECT MAX(v2.id) FROM witness_verdicts v2
                       WHERE v2.witness_id = v.witness_id)
           AND v.receipt_oid IS NOT NULL
           AND TRIM(v.receipt_oid) != ''
         GROUP BY l.file, l.symbol, v.verdict, v.receipt_oid
         ORDER BY learned_at DESC"
    ))?;
    let rows = stmt
        .query_map(params![project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let out: Vec<(String, DreamHeadline)> = rows
        .into_iter()
        .filter_map(
            |(file, symbol, verdict, receipt_oid, learned_at, committed_at)| {
                let displayed = committed_at
                    .filter(|at| !at.trim().is_empty())
                    .unwrap_or_else(|| learned_at.clone());
                headline_from_parts(
                    project.to_string(),
                    file,
                    symbol,
                    verdict,
                    receipt_oid,
                    displayed,
                )
                .map(|headline| (learned_at, headline))
            },
        )
        .collect();
    Ok(newest_first(out))
}

/// The list order of [`receipted_conclusions`], over `(learned_at, headline)`.
fn newest_first(mut out: Vec<(String, DreamHeadline)>) -> Vec<DreamHeadline> {
    out.sort_by(|(learned_a, a), (learned_b, b)| {
        date_of(learned_b)
            .cmp(&date_of(learned_a))
            .then_with(|| verdict_rank(&a.verdict).cmp(&verdict_rank(&b.verdict)))
            .then_with(|| learned_b.cmp(learned_a))
            .then_with(|| a.id.cmp(&b.id))
    });
    out.into_iter().map(|(_, headline)| headline).collect()
}

/// Every project's [`receipted_conclusions`], read in one statement, and the
/// state of the tables it was read at.
struct ConclusionsSnapshot {
    database: String,
    stamp: TableStamp,
    by_project: std::collections::HashMap<String, Vec<DreamHeadline>>,
}

/// Highest `witness_verdicts` id, highest `witness_ledger` id, live-event
/// floor. Both tables only ever gain rows, so an equal stamp is an equal join.
type TableStamp = (i64, i64, i64);

/// One snapshot per process: a daemon serves one database.
static SNAPSHOT: std::sync::Mutex<Option<std::sync::Arc<ConclusionsSnapshot>>> =
    std::sync::Mutex::new(None);

fn table_stamp(conn: &Connection) -> Result<TableStamp> {
    Ok(conn.query_row(
        &format!(
            "SELECT COALESCE((SELECT MAX(id) FROM witness_verdicts), 0),
                    COALESCE((SELECT MAX(id) FROM witness_ledger), 0),
                    {LIVE_EVENT_FLOOR_SQL}"
        ),
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?)
}

/// The file a connection reads; `None` for an in-memory database, which
/// is never cached.
fn database_of(conn: &Connection) -> Option<String> {
    conn.path()
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

fn read_snapshot(
    conn: &Connection,
    database: String,
    stamp: TableStamp,
) -> Result<std::sync::Arc<ConclusionsSnapshot>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT l.project, l.file, l.symbol, v.verdict, v.receipt_oid,
                MAX(v.created_at) AS learned_at,
                MAX(v.receipt_committed_at) AS committed_at
         FROM witness_verdicts v
         JOIN witness_ledger l ON l.id = v.witness_id
         WHERE v.id > {LIVE_EVENT_FLOOR_SQL}
           AND v.id = (SELECT MAX(v2.id) FROM witness_verdicts v2
                       WHERE v2.witness_id = v.witness_id)
           AND v.receipt_oid IS NOT NULL
           AND TRIM(v.receipt_oid) != ''
         GROUP BY l.project, l.file, l.symbol, v.verdict, v.receipt_oid"
    ))?;
    let mut grouped: std::collections::HashMap<String, Vec<(String, DreamHeadline)>> =
        std::collections::HashMap::new();
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, Option<String>>(6)?,
        ))
    })?;
    for row in rows {
        let (project, file, symbol, verdict, receipt_oid, learned_at, committed_at) = row?;
        let displayed = committed_at
            .filter(|at| !at.trim().is_empty())
            .unwrap_or_else(|| learned_at.clone());
        if let Some(headline) = headline_from_parts(
            project.clone(),
            file,
            symbol,
            verdict,
            receipt_oid,
            displayed,
        ) {
            grouped
                .entry(project)
                .or_default()
                .push((learned_at, headline));
        }
    }
    let snapshot = std::sync::Arc::new(ConclusionsSnapshot {
        database,
        stamp,
        by_project: grouped
            .into_iter()
            .map(|(project, rows)| (project, newest_first(rows)))
            .collect(),
    });
    *SNAPSHOT.lock().unwrap_or_else(|p| p.into_inner()) = Some(snapshot.clone());
    Ok(snapshot)
}

/// The snapshot of `database` at `stamp`, when that is the one held.
fn held_snapshot(database: &str, stamp: TableStamp) -> Option<std::sync::Arc<ConclusionsSnapshot>> {
    SNAPSHOT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .filter(|held| held.database == database && held.stamp == stamp)
}

/// [`receipted_conclusions`] for the prompt hook, which asks on every prompt
/// that names code: served from a snapshot of every project's conclusions
/// while neither table has gained a row, so a prompt costs two indexed
/// `MAX(id)` reads instead of the join over the project's whole ledger
/// (hundreds of ms warm, seconds on a cold page cache). Same rows, same order.
pub fn receipted_conclusions_cached(
    conn: &Connection,
    project: &str,
) -> Result<Vec<DreamHeadline>> {
    let Some(database) = database_of(conn) else {
        if !has_receipted_conclusion(conn, project)? {
            return Ok(Vec::new());
        }
        return receipted_conclusions(conn, project);
    };
    let stamp = table_stamp(conn)?;
    let snapshot = match held_snapshot(&database, stamp) {
        Some(held) => held,
        None => read_snapshot(conn, database, stamp)?,
    };
    Ok(snapshot
        .by_project
        .get(project)
        .cloned()
        .unwrap_or_default())
}

/// Take the snapshot [`receipted_conclusions_cached`] serves from, unless
/// the current one is already held. The daemon calls this before it opens
/// the prompt socket.
pub fn warm_receipted_conclusions(conn: &Connection) -> Result<()> {
    let Some(database) = database_of(conn) else {
        return Ok(());
    };
    let stamp = table_stamp(conn)?;
    if held_snapshot(&database, stamp).is_none() {
        read_snapshot(conn, database, stamp)?;
    }
    Ok(())
}

/// Whether [`warm_receipted_conclusions`] left a snapshot of the database
/// `conn` reads, at its current state.
#[cfg(test)]
pub(crate) fn conclusions_are_warm(conn: &Connection) -> bool {
    match (database_of(conn), table_stamp(conn)) {
        (Some(database), Ok(stamp)) => held_snapshot(&database, stamp).is_some(),
        _ => false,
    }
}

/// Lower sorts first: adverse before restorative before anything unknown.
fn verdict_rank(verdict: &str) -> u8 {
    match verdict {
        "anchor_obsolete" => 0,
        "superseded_by" => 1,
        "anchor_reinstated" => 2,
        _ => 3,
    }
}

/// Cheap existence probe: does this project have any receipt-bearing CURRENT
/// verdict (a witness's latest live event) at all? Hooks call this before doing any real work, so a project with no
/// dreams costs one indexed count.
pub fn has_receipted_conclusion(conn: &Connection, project: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*)
             FROM witness_verdicts v
             JOIN witness_ledger l ON l.id = v.witness_id
             WHERE l.project = ?1
               AND v.id > {LIVE_EVENT_FLOOR_SQL}
               AND v.id = (SELECT MAX(v2.id) FROM witness_verdicts v2
                           WHERE v2.witness_id = v.witness_id)
               AND v.receipt_oid IS NOT NULL
               AND TRIM(v.receipt_oid) != ''"
        ),
        params![project],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// Has `dream_id` already been delivered on `channel`?
pub fn already_delivered(conn: &Connection, dream_id: &str, channel: DeliveryChannel) -> bool {
    conn.query_row(
        "SELECT 1 FROM dream_deliveries WHERE dream_id = ?1 AND channel = ?2 LIMIT 1",
        params![dream_id, channel.as_str()],
        |_| Ok(()),
    )
    .is_ok()
}

/// Record that `dream_id` was shown on `channel`. Returns `true` when this
/// call is what recorded it (i.e. it had not been delivered before) — the
/// probe-cache dedupe the injection path gates on. `INSERT OR IGNORE`
/// against a `UNIQUE(dream_id, channel)` index makes the check and the write
/// one atomic step, so two hooks racing the same dream cannot both inject.
pub fn record_delivery(
    conn: &Connection,
    dream_id: &str,
    channel: DeliveryChannel,
    session_id: Option<&str>,
) -> Result<bool> {
    let changed = conn.execute(
        "INSERT OR IGNORE INTO dream_deliveries (dream_id, channel, session_id)
         VALUES (?1, ?2, ?3)",
        params![dream_id, channel.as_str(), session_id],
    )?;
    Ok(changed > 0)
}

/// What a claim attempt found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// This call recorded the delivery and may emit.
    Won,
    /// Already delivered (or the write failed for another reason): not shown.
    Lost,
    /// Another connection held the write lock for the whole busy wait. Nothing
    /// was recorded, and a retry on the same connection would wait again.
    Contended,
}

/// Claim `dream_id` for `channel` on a `Storage` handle, fail-soft. A delivery
/// that could not be recorded must not be shown, or it would repeat forever.
pub fn try_claim_delivery(
    storage: &Storage,
    dream_id: &str,
    channel: DeliveryChannel,
    session_id: Option<&str>,
) -> Claim {
    match storage.with_connection(|conn| record_delivery(conn, dream_id, channel, session_id)) {
        Ok(true) => Claim::Won,
        Ok(false) => Claim::Lost,
        Err(error) if is_busy(&error) => Claim::Contended,
        Err(_) => Claim::Lost,
    }
}

fn is_busy(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(code, _))
            if matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

/// [`try_claim_delivery`] as a yes/no: `false` on any storage error.
pub fn claim_delivery(
    storage: &Storage,
    dream_id: &str,
    channel: DeliveryChannel,
    session_id: Option<&str>,
) -> bool {
    try_claim_delivery(storage, dream_id, channel, session_id) == Claim::Won
}

/// Conclusion ids of the dreams the journal page lists as active and that no
/// channel has delivered yet. Run at the end of a pass, not on a hot path —
/// the cluster feed parses every v2 episode.
///
/// Only a receipt-bearing conclusion counts (honesty rule 1), and the list is
/// bounded by the feed's own per-partition cap, so the badge can never exceed
/// what the reader finds at the journal URL.
pub fn unread_dream_ids(conn: &Connection) -> Result<Vec<String>> {
    let feed = super::dream_clusters::load_dream_clusters(conn, None)?;
    let mut ids: Vec<String> = Vec::new();
    for cluster in &feed.active {
        let conclusion = &cluster.conclusion;
        let Some(receipt) = conclusion
            .receipt_oid
            .as_deref()
            .map(str::trim)
            .filter(|receipt| !receipt.is_empty())
        else {
            continue;
        };
        let id = conclusion_id(
            &cluster.project,
            &conclusion.file,
            conclusion.symbol.as_deref(),
            &conclusion.verdict,
            receipt,
        );
        if !ids.contains(&id) && !delivered_on_any_channel(conn, &id)? {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn delivered_on_any_channel(conn: &Connection, dream_id: &str) -> Result<bool> {
    let delivered: i64 = conn.query_row(
        "SELECT COUNT(*) FROM dream_deliveries WHERE dream_id = ?1",
        params![dream_id],
        |row| row.get(0),
    )?;
    Ok(delivered > 0)
}

/// Recompute the statusline badge baseline. Called at the end of a completed
/// pass; fail-soft, since a badge is never worth failing a cycle over.
pub fn refresh_badge_baseline(storage: &Storage) {
    let ids = match storage.with_connection(unread_dream_ids) {
        Ok(ids) => ids,
        Err(error) => {
            tracing::debug!(%error, "dream badge baseline unavailable (non-fatal)");
            return;
        }
    };
    let Ok(encoded) = serde_json::to_string(&ids) else {
        return;
    };
    let _ = storage.set_meta(META_BADGE_IDS, &encoded);
    let _ = storage.set_meta(META_BADGE_TOTAL, &ids.len().to_string());
    let _ = storage.set_meta(META_BADGE_AT, &chrono::Utc::now().to_rfc3339());
}

/// Unread dream count for the statusline: the dreams the last pass measured
/// as unread, minus those delivered since. `None` when no pass has written a
/// baseline **in this unit** — the caller must then render nothing at all,
/// never a zero, and never a total measured in the old per-verdict unit.
pub fn badge_unread(storage: &Storage) -> Option<i64> {
    let raw = storage.get_meta(META_BADGE_IDS).ok().flatten()?;
    let ids: Vec<String> = serde_json::from_str(&raw).ok()?;
    let still_unread = storage
        .with_connection(|conn| {
            let mut unread = 0_i64;
            for id in &ids {
                if !delivered_on_any_channel(conn, id)? {
                    unread += 1;
                }
            }
            Ok(unread)
        })
        .ok()?;
    Some(still_unread)
}

/// When the badge baseline was measured, for `status`. `None` until a pass
/// has written one.
pub fn badge_measured_at(storage: &Storage) -> Option<String> {
    storage.get_meta(META_BADGE_AT).ok().flatten()
}
