//! Shift Ledger (`reflections` + `meta["shift_ledger:<project>"]`) and
//! per-conversation Shift Map (`meta["story_map:<conv_id>"]`) persistence.

use std::collections::{BTreeSet, HashSet};

use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::ground::{ground_shifts, GroundedShift, Part};
use super::{story_map_disabled, ShiftEntry};
use crate::storage::Storage;

/// `by` of a map derived from receipts alone (no model wrote it).
pub const RECEIPTS_BY: &str = "receipts";

/// Tag marking a Shift Ledger row in `reflections`.
pub const LEDGER_TAG: &str = "narrative_shift";

const LEDGER_VERSION: u32 = 1;
const LEDGER_MAX_ENTRIES: usize = 200;
const LEDGER_MAX_BYTES: usize = 32_768;
const MAX_RECEIPTS: usize = 6;

const STORY_MAP_VERSION: u32 = 1;
// A full map is four entries of ~800 bytes with two-endpoint sides and a was/now pair
// (about 3.6 KB), plus the previous telling's ~0.4 KB: 4 KiB dropped entries. 6 KiB holds it.
const STORY_MAP_MAX_BYTES: usize = 6_144;
const STORY_MAP_MAX_PREV_ENDPOINTS: usize = 12;
const STORY_MAP_MAX_SESSIONS: usize = 50;

/// One grounded shift entry in `meta["shift_ledger:<project>"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub sig: String,
    pub kind: String,
    pub claim: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<String>,
    pub before: String,
    pub after: String,
    pub receipts: Vec<String>,
    pub first_conv: String,
    pub last_conv: String,
    pub rev: usize,
    pub first_at: i64,
    pub last_at: i64,
    #[serde(default)]
    pub liked: bool,
    #[serde(default)]
    pub reflection_id: Option<String>,
}

/// Bounded ring buffer of grounded project shifts stored at `meta["shift_ledger:<project>"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    pub v: u32,
    pub entries: Vec<LedgerEntry>,
}

impl Default for Ledger {
    fn default() -> Self {
        Self {
            v: LEDGER_VERSION,
            entries: Vec::new(),
        }
    }
}

/// Current and previous story map stored at `meta["story_map:<conv_id>"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoryMap {
    pub v: u32,
    pub project: String,
    pub conv_id: String,
    pub current: StoryMapCurrent,
    pub previous: Option<StoryMapPrevious>,
}

/// Current telling in [`StoryMap`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoryMapCurrent {
    pub rev: usize,
    pub at: i64,
    pub by: String,
    pub covered_msgs: usize,
    pub entries: Vec<GroundedShift>,
}

/// Summary of the previous telling in [`StoryMap`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoryMapPrevious {
    pub rev: usize,
    pub at: i64,
    pub sigs: Vec<String>,
    pub endpoints: Vec<String>,
}

/// A new `reflections` row prepared by [`plan_ledger`].
#[derive(Debug, Clone, PartialEq)]
pub struct NewLedgerRow {
    pub sig: String,
    pub content: String,
    pub tags: Vec<String>,
    pub entry: LedgerEntry,
}

/// Result of [`plan_ledger`]: updated existing entries plus new reflection rows to insert.
#[derive(Debug, Clone, PartialEq)]
pub struct LedgerPlan {
    pub existing: Vec<LedgerEntry>,
    pub new_rows: Vec<NewLedgerRow>,
}

impl<'de> Deserialize<'de> for Part {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawPart {
            Endpoint {
                scope: String,
                sym: Option<String>,
                mark: Option<String>,
                tier: String,
            },
            Op {
                op: String,
                tier: String,
            },
        }

        let parse_tier = |t: &str| -> Result<&'static str, D::Error> {
            match t {
                "verified" => Ok("verified"),
                "model" => Ok("model"),
                _ => Err(serde::de::Error::custom("invalid part tier")),
            }
        };

        match RawPart::deserialize(deserializer)? {
            RawPart::Endpoint {
                scope,
                sym,
                mark,
                tier,
            } => Ok(Part::Endpoint {
                scope,
                sym,
                mark,
                tier: parse_tier(&tier)?,
            }),
            RawPart::Op { op, tier } => {
                let static_op = match op.as_str() {
                    "->" => "->",
                    "~>" => "~>",
                    "-x->" => "-x->",
                    _ => return Err(serde::de::Error::custom("invalid edge op")),
                };
                Ok(Part::Op {
                    op: static_op,
                    tier: parse_tier(&tier)?,
                })
            }
        }
    }
}

impl<'de> Deserialize<'de> for GroundedShift {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct RawGroundedShift {
            sig: String,
            kind: String,
            grounded: bool,
            moved: bool,
            liked: bool,
            claim: String,
            #[serde(default)]
            was: Option<String>,
            #[serde(default)]
            now: Option<String>,
            receipts: Vec<String>,
            before: Vec<Part>,
            after: Vec<Part>,
        }
        let raw = RawGroundedShift::deserialize(deserializer)?;
        Ok(GroundedShift {
            sig: raw.sig,
            kind: raw.kind,
            grounded: raw.grounded,
            moved: raw.moved,
            liked: raw.liked,
            claim: raw.claim,
            was: raw.was,
            now: raw.now,
            receipts: raw.receipts,
            before: raw.before,
            after: raw.after,
        })
    }
}

/// Returns true when `tags` marks a Shift Ledger reflection (`narrative_shift`).
pub fn is_ledger_row(tags: &[String]) -> bool {
    tags.iter().any(|t| t == LEDGER_TAG)
}

pub(super) fn ledger_meta_key(project: &str) -> String {
    format!("shift_ledger:{project}")
}

fn story_map_meta_key(conv_id: &str) -> String {
    format!("story_map:{conv_id}")
}

/// Renders a `Part` slice back to canonical side text (`"-"`, `"scope:sym+"`, `"a -> b"`).
pub fn render_parts(parts: &[Part]) -> String {
    if parts.is_empty() {
        return "-".to_string();
    }
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Endpoint {
                scope, sym, mark, ..
            } => {
                out.push_str(scope);
                if let Some(s) = sym {
                    out.push(':');
                    out.push_str(s);
                }
                if let Some(m) = mark {
                    out.push_str(m);
                }
            }
            Part::Op { op, .. } => {
                out.push(' ');
                out.push_str(op);
                out.push(' ');
            }
        }
    }
    out
}

/// The reflection text of one shift: `[header] before => after - <what changed>`. A shift
/// with a `now` sentence says it as `Before: <was> After: <now>` (`New: <now>` when there
/// was no before), the way the pane does; an older one keeps its claim.
fn format_ledger_content(
    by: &str,
    kind: &str,
    rev: usize,
    receipts: &[String],
    before: &str,
    after: &str,
    shift: &GroundedShift,
) -> String {
    let said = match (&shift.was, &shift.now) {
        (Some(was), Some(now)) => format!("Before: {was} After: {now}"),
        (None, Some(now)) => format!("New: {now}"),
        _ => shift.claim.clone(),
    };
    format!(
        "[shift: {}, kind={kind}, rev={rev}, receipts={}] {before} => {after} - {said}",
        if by == RECEIPTS_BY {
            "from receipts"
        } else {
            "model-derived"
        },
        receipts.join(",")
    )
}

fn format_ledger_tags(
    by: &str,
    project: &str,
    conv_id: &str,
    rev: usize,
    kind: &str,
    sig: &str,
) -> Vec<String> {
    let mut tags = vec![
        LEDGER_TAG.to_string(),
        format!("shift_project:{project}"),
        format!("shift_conv:{conv_id}"),
        format!("shift_rev_{rev}"),
        format!("shift_kind_{kind}"),
        format!("shift_sig_{sig}"),
        "shift_grounded".to_string(),
    ];
    if by == RECEIPTS_BY {
        tags.push("shift_by_receipts".to_string());
    }
    tags
}

fn union_receipts(a: &[String], b: &[String]) -> Vec<String> {
    let rank = |r: &str| match r.split(':').next() {
        Some("oid") => 0u8,
        Some("edge") => 1,
        Some("node") => 2,
        _ => 3,
    };
    let mut set: BTreeSet<(u8, String)> = BTreeSet::new();
    for r in a.iter().chain(b.iter()) {
        set.insert((rank(r), r.clone()));
    }
    set.into_iter().map(|(_, r)| r).take(MAX_RECEIPTS).collect()
}

/// Loads `meta["shift_ledger:<project>"]`. Missing, corrupt, or oversized values
/// return an empty [`Ledger`].
pub fn load_ledger(storage: &Storage, project: &str) -> Ledger {
    let key = ledger_meta_key(project);
    let Ok(Some(raw)) = storage.get_meta(&key) else {
        return Ledger::default();
    };
    if raw.len() > LEDGER_MAX_BYTES {
        return Ledger::default();
    }
    let Ok(ledger) = serde_json::from_str::<Ledger>(&raw) else {
        return Ledger::default();
    };
    if ledger.v != LEDGER_VERSION || ledger.entries.len() > LEDGER_MAX_ENTRIES {
        return Ledger::default();
    }
    ledger
}

pub(super) fn cap_and_serialize_ledger(mut ledger: Ledger) -> anyhow::Result<String> {
    ledger.v = LEDGER_VERSION;
    if ledger.entries.len() > LEDGER_MAX_ENTRIES {
        ledger.entries.truncate(LEDGER_MAX_ENTRIES);
    }
    loop {
        let json = serde_json::to_string(&ledger)?;
        if json.len() <= LEDGER_MAX_BYTES || ledger.entries.is_empty() {
            return Ok(json);
        }
        ledger.entries.pop();
    }
}

/// Plans ledger updates and new `reflections` rows for grounded shifts.
pub fn plan_ledger(
    storage: &Storage,
    project: &str,
    conv_id: &str,
    rev: usize,
    now: i64,
    by: &str,
    shifts: &[GroundedShift],
) -> LedgerPlan {
    let ledger = load_ledger(storage, project);
    let mut existing = ledger.entries;
    let mut new_rows: Vec<NewLedgerRow> = Vec::new();

    for shift in shifts {
        if !shift.grounded {
            continue;
        }
        if let Some(entry) = existing.iter_mut().find(|e| e.sig == shift.sig) {
            entry.last_conv = conv_id.to_string();
            entry.rev = rev;
            entry.last_at = now;
            entry.receipts = union_receipts(&entry.receipts, &shift.receipts);
            continue;
        }
        if new_rows.iter().any(|r| r.sig == shift.sig) {
            continue;
        }
        let sig_tag = format!("shift_sig_{}", shift.sig);
        let already_in_reflections = storage
            .get_ledger_reflections_by_tag(&sig_tag, 1)
            .map(|rows| {
                rows.iter()
                    .any(|(_, _, tags, _)| tags.iter().any(|t| t == &sig_tag))
            })
            .unwrap_or(false);
        if already_in_reflections {
            continue;
        }

        let before = render_parts(&shift.before);
        let after = render_parts(&shift.after);
        let receipts = union_receipts(&[], &shift.receipts);
        let content =
            format_ledger_content(by, &shift.kind, rev, &receipts, &before, &after, shift);
        let tags = format_ledger_tags(by, project, conv_id, rev, &shift.kind, &shift.sig);
        let entry = LedgerEntry {
            sig: shift.sig.clone(),
            kind: shift.kind.clone(),
            claim: shift.claim.clone(),
            was: shift.was.clone(),
            now: shift.now.clone(),
            before,
            after,
            receipts,
            first_conv: conv_id.to_string(),
            last_conv: conv_id.to_string(),
            rev,
            first_at: now,
            last_at: now,
            liked: false,
            reflection_id: None,
        };
        new_rows.push(NewLedgerRow {
            sig: shift.sig.clone(),
            content,
            tags,
            entry,
        });
    }

    LedgerPlan { existing, new_rows }
}

/// Commits the planned ledger updates and actually-inserted reflection IDs to `meta["shift_ledger:<project>"]`.
pub fn commit_ledger(
    storage: &Storage,
    project: &str,
    plan: &LedgerPlan,
    inserted: &[(String, String)],
) -> anyhow::Result<()> {
    let mut entries: Vec<LedgerEntry> = Vec::with_capacity(inserted.len() + plan.existing.len());
    for (sig, refl_id) in inserted {
        if let Some(row) = plan.new_rows.iter().find(|r| &r.sig == sig) {
            if !entries.iter().any(|e| &e.sig == sig) {
                let mut entry = row.entry.clone();
                entry.reflection_id = Some(refl_id.clone());
                entries.push(entry);
            }
        }
    }
    for entry in &plan.existing {
        if !entries.iter().any(|e| e.sig == entry.sig) {
            entries.push(entry.clone());
        }
    }
    // Newest-first by last_at (stable sort preserves order within the same timestamp).
    entries.sort_by_key(|e| std::cmp::Reverse(e.last_at));

    let json = cap_and_serialize_ledger(Ledger {
        v: LEDGER_VERSION,
        entries,
    })?;
    storage.set_meta(&ledger_meta_key(project), &json)
}

fn collect_previous_endpoints(entries: &[GroundedShift]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in entries {
        for part in entry.before.iter().chain(entry.after.iter()) {
            if let Part::Endpoint { scope, sym, .. } = part {
                let label = match sym {
                    Some(s) => format!("{scope}:{s}"),
                    None => scope.clone(),
                };
                if !out.contains(&label) {
                    out.push(label);
                    if out.len() >= STORY_MAP_MAX_PREV_ENDPOINTS {
                        return out;
                    }
                }
            }
        }
    }
    out
}

/// Builds a [`StoryMap`] for the current telling, marking `moved` and `liked` on each entry.
#[allow(clippy::too_many_arguments)]
pub fn build_story_map(
    prev: Option<&StoryMap>,
    project: &str,
    conv_id: &str,
    rev: usize,
    at: i64,
    by: &str,
    covered: usize,
    liked: &HashSet<String>,
    mut shifts: Vec<GroundedShift>,
) -> StoryMap {
    let prev_sigs: HashSet<&str> = prev
        .map(|p| p.current.entries.iter().map(|e| e.sig.as_str()).collect())
        .unwrap_or_default();

    for entry in &mut shifts {
        entry.moved = prev.is_none() || !prev_sigs.contains(entry.sig.as_str());
        entry.liked = entry.grounded && liked.contains(&entry.sig);
    }

    let previous = prev.map(|p| StoryMapPrevious {
        rev: p.current.rev,
        at: p.current.at,
        sigs: p.current.entries.iter().map(|e| e.sig.clone()).collect(),
        endpoints: collect_previous_endpoints(&p.current.entries),
    });

    StoryMap {
        v: STORY_MAP_VERSION,
        project: project.to_string(),
        conv_id: conv_id.to_string(),
        current: StoryMapCurrent {
            rev,
            at,
            by: by.to_string(),
            covered_msgs: covered,
            entries: shifts,
        },
        previous,
    }
}

fn cap_and_serialize_story_map(map: &StoryMap) -> anyhow::Result<String> {
    let mut capped = map.clone();
    capped.v = STORY_MAP_VERSION;

    loop {
        let json = serde_json::to_string(&capped)?;
        if json.len() <= STORY_MAP_MAX_BYTES {
            return Ok(json);
        }
        if let Some(pos) = capped.current.entries.iter().rposition(|e| !e.grounded) {
            capped.current.entries.remove(pos);
            continue;
        }
        if !capped.current.entries.is_empty() {
            capped.current.entries.pop();
            continue;
        }
        if let Some(ref mut prev) = capped.previous {
            if !prev.endpoints.is_empty() {
                prev.endpoints.pop();
                continue;
            }
            if !prev.sigs.is_empty() {
                prev.sigs.pop();
                continue;
            }
        }
        if capped.previous.is_some() {
            capped.previous = None;
            continue;
        }
        return Ok(json);
    }
}

/// Saves `map` to `meta["story_map:<conv_id>"]` under the 4096-byte cap, then
/// prunes older `story_map:%` keys so at most 50 remain.
pub fn save_story_map(storage: &Storage, map: &StoryMap) -> anyhow::Result<()> {
    let json = cap_and_serialize_story_map(map)?;
    storage.set_meta(&story_map_meta_key(&map.conv_id), &json)?;
    let _ = prune_story_maps(storage);
    Ok(())
}

fn prune_story_maps(storage: &Storage) -> anyhow::Result<()> {
    storage.with_connection(|conn| {
        let mut stmt = conn.prepare("SELECT key, value FROM meta WHERE key LIKE 'story_map:%'")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut items: Vec<(i64, String)> = Vec::new();
        for row in rows.flatten() {
            let (key, val) = row;
            let at = serde_json::from_str::<serde_json::Value>(&val)
                .ok()
                .and_then(|v| v.get("current")?.get("at")?.as_i64())
                .unwrap_or(i64::MIN);
            items.push((at, key));
        }
        if items.len() <= STORY_MAP_MAX_SESSIONS {
            return Ok(());
        }
        items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let to_delete = items.len() - STORY_MAP_MAX_SESSIONS;
        for (_, key) in items.into_iter().take(to_delete) {
            let _ = conn.execute("DELETE FROM meta WHERE key = ?1", params![key]);
        }
        Ok(())
    })
}

/// Loads `meta["story_map:<conv_id>"]`. Missing, corrupt, or oversized values return `None`.
pub fn load_story_map(storage: &Storage, conv_id: &str) -> Option<StoryMap> {
    let raw = storage.get_meta(&story_map_meta_key(conv_id)).ok()??;
    if raw.len() > STORY_MAP_MAX_BYTES {
        return None;
    }
    let map = serde_json::from_str::<StoryMap>(&raw).ok()?;
    if map.v != STORY_MAP_VERSION {
        return None;
    }
    Some(map)
}

/// Extracts the UUID from `store_reflection_internal`'s status string (`ID: <uuid>`).
pub(crate) fn reflection_id_from(stored: &str) -> Option<String> {
    for line in stored.lines() {
        if let Some(rest) = line.trim().strip_prefix("ID:") {
            let id = rest.trim();
            if !id.is_empty() {
                return Some(id.to_string());
            }
        }
    }
    None
}

/// Grounds `shifts`, appends new grounded rows to `reflections` and `meta["shift_ledger:<project>"]`,
/// and writes `meta["story_map:<conv_id>"]`. Swallows and logs any error.
pub async fn record_story_map(
    engine: &crate::engine::Engine,
    project: &str,
    conv_id: &str,
    rev: usize,
    covered: usize,
    by: &str,
    shifts: Vec<ShiftEntry>,
) {
    if story_map_disabled() {
        return;
    }
    super::likes::sync_likes(
        engine.storage(),
        project,
        &super::likes::likes_path(engine.data_dir()),
    );
    if shifts.is_empty() {
        return;
    }
    let _op = match engine.storage().operation_lock() {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("CSR: story map: operation lock: {e}");
            return;
        }
    };

    let grounded = ground_shifts(engine.storage(), project, conv_id, &shifts);
    if grounded.is_empty() {
        return;
    }

    let now = chrono::Utc::now().timestamp();
    let plan = plan_ledger(engine.storage(), project, conv_id, rev, now, by, &grounded);

    let mut inserted: Vec<(String, String)> = Vec::with_capacity(plan.new_rows.len());
    for row in &plan.new_rows {
        match crate::mcp::tools::store_reflection_internal(
            engine.storage(),
            engine.embeddings(),
            engine.search(),
            &row.content,
            &row.tags,
        )
        .await
        {
            Ok(out) => match reflection_id_from(&out) {
                Some(id) => inserted.push((row.sig.clone(), id)),
                None => eprintln!("CSR: story map: missing ID in stored reflection output"),
            },
            Err(e) => {
                eprintln!("CSR: story map: store reflection {}: {e}", row.sig);
            }
        }
    }

    if let Err(e) = commit_ledger(engine.storage(), project, &plan, &inserted) {
        eprintln!("CSR: story map: commit ledger: {e}");
    }

    let ledger = load_ledger(engine.storage(), project);
    let liked: HashSet<String> = ledger
        .entries
        .iter()
        .filter(|e| e.liked)
        .map(|e| e.sig.clone())
        .collect();
    let prev = load_story_map(engine.storage(), conv_id);
    let map = build_story_map(
        prev.as_ref(),
        project,
        conv_id,
        rev,
        now,
        by,
        covered,
        &liked,
        grounded,
    );
    if let Err(e) = save_story_map(engine.storage(), &map) {
        eprintln!("CSR: story map: save story map: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::story_map::{parse_shift_line, sig};

    fn test_engine() -> (crate::engine::Engine, std::sync::Arc<Storage>) {
        let storage = std::sync::Arc::new(Storage::open_memory().unwrap());
        let embeddings = std::sync::Arc::new(crate::embeddings::EmbeddingEngine::new().unwrap());
        let search = std::sync::Arc::new(tokio::sync::RwLock::new(
            crate::search::SearchEngine::new(100),
        ));
        let engine = crate::engine::Engine::from_parts(
            storage.clone(),
            embeddings,
            search,
            std::path::PathBuf::from("/tmp"),
        );
        (engine, storage)
    }

    fn seed_evo_row(storage: &Storage, conv_id: &str, file_path: &str, sym: &str) {
        storage
            .with_connection(|c| {
                c.execute(
                    "INSERT INTO code_evolution (
                        id, session_id, project_name, file_path, language, timestamp,
                        functions_added, functions_removed, types_added, types_removed
                    ) VALUES ('evo_9f12a0c1_1', ?1, 'csr', ?2, 'rust', '2026-10-14T00:00:01Z', ?3, '[]', '[]', '[]')",
                    params![conv_id, file_path, format!("[\"{sym}\"]")],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn record_story_map_writes_rows_ledger_and_map() {
        let (engine, storage) = test_engine();
        seed_evo_row(
            &storage,
            "conv-e2e",
            "/repo/src/summarizer.rs",
            "ground_shifts",
        );
        let entry = parse_shift_line(
            "decision|-|summarizer.rs:ground_shifts+|Check shift endpoints against AST rows",
        )
        .unwrap();
        let expected_sig = sig("csr", &entry);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(record_story_map(
            &engine,
            "csr",
            "conv-e2e",
            1,
            24,
            "Haiku",
            vec![entry],
        ));

        let rows = storage
            .get_ledger_reflections_by_tag("narrative_shift", 10)
            .unwrap();
        assert_eq!(rows.len(), 1);
        let (refl_id, _, _, _) = &rows[0];

        let ledger = load_ledger(&storage, "csr");
        assert_eq!(ledger.entries.len(), 1);
        assert_eq!(ledger.entries[0].sig, expected_sig);
        assert_eq!(
            ledger.entries[0].reflection_id.as_deref(),
            Some(refl_id.as_str())
        );

        let map = load_story_map(&storage, "conv-e2e").expect("story_map stored");
        assert_eq!(map.current.by, "Haiku");
        assert_eq!(map.current.entries.len(), 1);
        assert_eq!(map.current.entries[0].sig, expected_sig);
        assert!(map.current.entries[0].grounded);
    }
}
