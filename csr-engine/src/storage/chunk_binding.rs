//! Chunk -> witness binding (v10 "dreaming" read path — see `crate::dream`).
//!
//! Search results carry conversation ids, not `(file, symbol)` anchors, so
//! serving a "this chunk's code claim is stale" hint at search time requires
//! resolving a conversation id back to whatever symbols the conversation
//! actually named — and then asking `witness_verdicts` for the CURRENT
//! state of that symbol.
//!
//! # Two-channel consumption (the deliberate v10 contract)
//!
//! Every hit this module surfaces carries a [`VerdictChannel`]:
//!
//! 1. **Demote** — the symbol has negative-latest witnesses AND no witness
//!    intact at the observed HEAD: truly gone or fully stale.
//!    Rank-affecting.
//! 2. **Annotate** — the symbol has at least one negative-latest witness
//!    AND at least one witness intact at the observed HEAD (the plain
//!    A -> B evolution). NO rank effect: consumers annotate the chunk with
//!    "symbol evolved since earlier evidence; current as of `receipt_oid`",
//!    where `receipt_oid` is the receipt of the most recent negative event
//!    for the symbol.
//!
//! Exact `witness_chunk_bindings` carry the stable chunk id to consumers.
//! Legacy witnesses without that relation surface a conversation-only hit;
//! the storage facade may safely recover it only when the complete persisted
//! conversation has one chunk. Ambiguous multi-chunk legacy evidence abstains
//! instead of guessing from chunk text or demoting siblings.
//!
//! # The actual link: `code_nodes.first_conv_id` / `last_conv_id`
//!
//! `code_nodes` already carries direct conversation attribution on every
//! row (`first_conv_id`: the conversation that introduced the symbol;
//! `last_conv_id`: the conversation that most recently touched it — see
//! `storage::codegraph`'s module doc, "every node and edge carries `conv_id`
//! / `session_id` provenance"). `code_edges.conv_id` carries the same kind
//! of attribution but for a RELATION (a call/import site), not for the
//! symbol's own definition — `code_nodes` is the direct `(file, symbol)`
//! link this module needs, so `codegraph::nodes_for_conversations` (which
//! this module calls) queries `code_nodes`, not `code_edges`.
//!
//! # The qualification mismatch, and its fallback
//!
//! `code_nodes.name` is the UNQUALIFIED symbol name emitted by extraction
//! (`extraction::codegraph` deliberately carries no impl/class container
//! rows — see `import::backfill::qualify_witness_symbols`'s doc comment).
//! `witness_ledger.symbol`, by contrast, is TYPE-QUALIFIED for exactly the
//! symbols `qualify_witness_symbols` could resolve to a containing
//! impl/class span (`"Container::name"` for Rust, `"Container.name"` for
//! dot-separated languages) — minted that way specifically so two unrelated
//! same-named methods in different containers don't collide in the ledger.
//!
//! Binding considers the complete suffix-compatible candidate set: every
//! symbol that is either exactly `name` or ends with a known container
//! separator (`"::"` or `"."`) immediately followed by `name`. If EXACTLY
//! ONE such symbol exists, bind to it. A bare exact spelling is not preferred
//! over a qualified spelling with the same terminal name: `shared` plus
//! `outer.shared` is two candidates and therefore ambiguous. If two or more
//! exist (e.g. `Foo::run` and
//!    `Bar::run` both present for the same file, and `code_nodes` only says
//!    `"run"`), the match is genuinely ambiguous — **abstain**: no binding
//!    is produced for that node, rather than guessing.
//!
//! # Append-only identity-lineage preference
//!
//! `codegraph stamp-spans` re-extracts current anchors with the production
//! extractor and appends them as `source_kind = 'backfill_rederived_v2'`.
//! Each run has a unique `source_id` and a `witness_generations` manifest.
//! Binding ignores incomplete runs, rejects generations not causally at or
//! behind the repository's current HEAD, and chooses the one causal maximum
//! COMPLETE generation (newest completed run breaks same-HEAD ties). The
//! manifest is mutable bookkeeping; `witness_ledger` remains append-only.
//! Old bare and `#N` rows remain auditable but cannot poison the selected
//! corrected lineage.
//!
//! A disambiguated collision symbol (`"name#2"`, `"name#3"`, ... — see
//! `qualify_witness_symbols`'s "collision safety net") poisons the whole
//! base name: if the file's witness symbol set contains ANY `#N`-suffixed
//! variant sharing the same base (e.g. `Foo::run#2` alongside `Foo::run`),
//! binding for that base name ABSTAINS entirely — exact match AND suffix
//! fallback both. The `#N` suffix means the ledger knows of multiple
//! same-named spans in that file, and a bare `code_nodes.name` has no
//! signal at all for which duplicate it should bind to — binding the
//! unsuffixed form anyway would silently attribute the wrong span's
//! verdict.

use anyhow::Result;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::codegraph;
use super::witness_verdicts;

use super::witness_ledger::WITNESS_EXTRACTOR_VERSION as CURRENT_EXTRACTOR_VERSION;

#[cfg(test)]
thread_local! {
    static ANCESTRY_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Comparisons already answered in this process, by repository (common dir)
/// and commit pair. Once both commits exist their ancestry never changes, so
/// an answer holds for the life of the process; errors are not kept. The
/// prompt render re-asks the same (generation HEAD, current HEAD) pairs on
/// every prompt: sampled 2026-10-11 at background priority, merge-base walks
/// were half of the slowest renders' time.
type AncestryKey = (
    std::path::PathBuf,
    codewitness::ObjectId,
    codewitness::ObjectId,
);
static ANCESTRY_MEMO: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<AncestryKey, codewitness::CausalOrder>>,
> = std::sync::LazyLock::new(Default::default);

/// Bound on [`ANCESTRY_MEMO`]; it is emptied when full (~100 bytes an entry).
const ANCESTRY_MEMO_MAX: usize = 100_000;

fn compare_commits(
    auditor: &codewitness::Auditor,
    left: codewitness::ObjectId,
    right: codewitness::ObjectId,
) -> codewitness::Result<codewitness::CausalOrder> {
    #[cfg(test)]
    ANCESTRY_COMPARISONS.with(|count| count.set(count.get() + 1));
    let key = (auditor.repo().common_dir().to_path_buf(), left, right);
    if let Some(order) = ANCESTRY_MEMO
        .lock()
        .ok()
        .and_then(|memo| memo.get(&key).copied())
    {
        return Ok(order);
    }
    let order = codewitness::causal::compare(auditor.repo(), left, right)?;
    if let Ok(mut memo) = ANCESTRY_MEMO.lock() {
        if memo.len() >= ANCESTRY_MEMO_MAX {
            memo.clear();
        }
        memo.insert(key, order);
    }
    Ok(order)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LineageSelection {
    Legacy,
    Derived(String),
    Abstain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LineageCacheKey {
    project: String,
    file: String,
    current_head: String,
    max_manifest_id: i64,
}

const LINEAGE_CACHE_CAPACITY: usize = 128;
type LineageCache = VecDeque<(LineageCacheKey, LineageSelection)>;

struct LineageContext {
    cache: LineageCache,
    auditors: BTreeMap<String, Option<(codewitness::Auditor, codewitness::ObjectId)>>,
}

impl LineageContext {
    fn new() -> Self {
        Self {
            cache: VecDeque::with_capacity(LINEAGE_CACHE_CAPACITY),
            auditors: BTreeMap::new(),
        }
    }

    fn cached_lineage(&mut self, key: &LineageCacheKey) -> Option<LineageSelection> {
        let position = self
            .cache
            .iter()
            .position(|(candidate, _)| candidate == key)?;
        let entry = self
            .cache
            .remove(position)
            .expect("position came from the same lineage cache");
        let selection = entry.1.clone();
        self.cache.push_front(entry);
        Some(selection)
    }

    fn cache_lineage(&mut self, key: LineageCacheKey, selection: &LineageSelection) {
        if let Some(position) = self
            .cache
            .iter()
            .position(|(candidate, _)| candidate == &key)
        {
            self.cache.remove(position);
        }
        self.cache.push_front((key, selection.clone()));
        self.cache.truncate(LINEAGE_CACHE_CAPACITY);
    }

    fn repository(
        &mut self,
        repo_root: &str,
    ) -> Option<&(codewitness::Auditor, codewitness::ObjectId)> {
        self.auditors
            .entry(repo_root.to_string())
            .or_insert_with(|| {
                let auditor = codewitness::Auditor::open(repo_root).ok()?;
                let head = auditor.repo().head_id().ok()?.detach();
                Some((auditor, head))
            })
            .as_ref()
    }
}

type FileKey = (String, String);
type SymbolsByFile = BTreeMap<FileKey, Vec<String>>;
type LineagesByFile = BTreeMap<FileKey, LineageSelection>;

fn selected_lineage(
    conn: &Connection,
    project: &str,
    file: &str,
    context: &mut LineageContext,
) -> Result<LineageSelection> {
    let (max_manifest_id, manifest_count, rooted_count, min_root, max_root): (
        Option<i64>,
        i64,
        i64,
        Option<String>,
        Option<String>,
    ) = conn.query_row(
        "SELECT MAX(id), COUNT(*), COUNT(repo_root), MIN(repo_root), MAX(repo_root)
         FROM witness_generations
         WHERE project = ?1 AND file = ?2 AND status = 'complete'",
        rusqlite::params![project, file],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )?;
    let Some(max_manifest_id) = max_manifest_id else {
        return Ok(LineageSelection::Legacy);
    };

    // Every COMPLETE manifest participates in the trust decision. A missing,
    // empty, or conflicting root makes the whole lineage ambiguous; never use
    // a first-non-NULL compatibility fallback. Production publication always
    // supplies the resolved root when it constructs the COMPLETE manifest.
    if rooted_count != manifest_count || min_root != max_root {
        return Ok(LineageSelection::Abstain);
    }
    let Some(repo_root) = min_root.filter(|root| !root.trim().is_empty()) else {
        return Ok(LineageSelection::Abstain);
    };
    let Some((_, current_head)) = context.repository(&repo_root) else {
        return Ok(LineageSelection::Abstain);
    };
    let current_head = *current_head;

    // This small per-binding-call LRU is deliberately scoped to one SQLite
    // snapshot, so separate/restored databases cannot share a cached lineage.
    // A new COMPLETE publication changes max_manifest_id and a checkout
    // changes current_head, providing natural invalidation within the call.
    let cache_key = LineageCacheKey {
        project: project.to_string(),
        file: file.to_string(),
        current_head: current_head.to_string(),
        max_manifest_id,
    };
    if let Some(selection) = context.cached_lineage(&cache_key) {
        return Ok(selection);
    }

    let (auditor, _) = context
        .repository(&repo_root)
        .expect("repository and HEAD were resolved above");

    // Collapse publications at the same HEAD and extractor version in SQL
    // before touching the commit graph. MAX(id) implements the established
    // newest-manifest tie within one version without merging versioned
    // ledger lineages.
    let mut statement = conn.prepare(
        "SELECT generation_id, head_oid, extractor_version
         FROM witness_generations
         WHERE id IN (
             SELECT MAX(id)
             FROM witness_generations
             WHERE project = ?1 AND file = ?2 AND status = 'complete'
             GROUP BY head_oid, extractor_version
         )
         ORDER BY id DESC",
    )?;
    let generations = statement
        .query_map(rusqlite::params![project, file], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut eligible = Vec::new();
    for (generation_id, head_oid, extractor_version) in generations {
        let Ok(head) = head_oid.parse::<codewitness::ObjectId>() else {
            continue;
        };
        if matches!(
            compare_commits(auditor, head, current_head),
            Ok(codewitness::CausalOrder::AncestorOf | codewitness::CausalOrder::Equal)
        ) {
            eligible.push((generation_id, head_oid, extractor_version, head));
        }
    }
    if eligible.is_empty() {
        let selection = LineageSelection::Abstain;
        context.cache_lineage(cache_key, &selection);
        return Ok(selection);
    }

    // Choose the causal maximum HEAD, not the row inserted last. Multiple
    // incomparable maxima are ambiguous and therefore abstain. At the same
    // HEAD, newest COMPLETE run wins; unique run ids prevent cross-run union.
    let mut maxima: Vec<&(String, String, String, codewitness::ObjectId)> = Vec::new();
    for candidate in &eligible {
        let dominated = eligible.iter().any(|other| {
            if candidate.1 == other.1 {
                return false;
            }
            matches!(
                compare_commits(auditor, candidate.3, other.3),
                Ok(codewitness::CausalOrder::AncestorOf)
            )
        });
        if !dominated {
            maxima.push(candidate);
        }
    }
    // Cross-version rule at the one causal-maximum HEAD: prefer the current
    // engine's extractor; if absent, accept exactly one other version; if
    // multiple non-current versions coexist, abstain rather than false-bind.
    // Different causal-maximum HEADs remain ambiguous regardless of version.
    let selection = match maxima.first() {
        Some(first) if maxima.iter().all(|generation| generation.1 == first.1) => maxima
            .iter()
            .find(|generation| generation.2 == CURRENT_EXTRACTOR_VERSION)
            .map_or_else(
                || match maxima.as_slice() {
                    [generation] => LineageSelection::Derived(generation.0.clone()),
                    _ => LineageSelection::Abstain,
                },
                |generation| LineageSelection::Derived(generation.0.clone()),
            ),
        _ => LineageSelection::Abstain,
    };
    context.cache_lineage(cache_key, &selection);
    Ok(selection)
}

pub use super::witness_verdicts::ChunkWitnessVerdict;

/// The two known container separators `import::backfill::container_spans`
/// mints (`"::"` for Rust, `"."` for the rest) — see this module's doc
/// comment on the suffix fallback.
const CONTAINER_SEPARATORS: [&str; 2] = ["::", "."];

/// DISTINCT non-NULL `witness_ledger.symbol` values for the selected COMPLETE
/// generation (or legacy fallback) of every `(project,file)` pair. Generation
/// selection consults git ancestry; symbol lookup hits
/// `idx_witness_ledger_lookup(project,file,symbol)`.
fn witness_symbols_for_files(
    conn: &Connection,
    files: &[(String, String)],
) -> Result<(SymbolsByFile, LineagesByFile)> {
    let mut out: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut lineages = BTreeMap::new();
    if files.is_empty() {
        return Ok((out, lineages));
    }
    let mut lineage_context = LineageContext::new();
    for (project, file) in files {
        let lineage = selected_lineage(conn, project, file, &mut lineage_context)?;
        let (predicate, source_id): (&str, Option<&str>) = match &lineage {
            LineageSelection::Legacy => (
                "wl.source_kind <> 'backfill_rederived_v2' AND ?3 IS NULL",
                None,
            ),
            LineageSelection::Derived(source_id) => (
                "wl.source_kind = 'backfill_rederived_v2' AND wl.source_id = ?3",
                Some(source_id),
            ),
            LineageSelection::Abstain => {
                lineages.insert((project.clone(), file.clone()), lineage);
                continue;
            }
        };
        let sql = format!(
            "SELECT DISTINCT wl.symbol FROM witness_ledger wl
             WHERE wl.project = ?1 AND wl.file = ?2 AND wl.symbol IS NOT NULL
               AND {predicate}"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params![project, file, source_id], |row| {
            row.get::<_, String>(0)
        })?;
        for row in rows {
            out.entry((project.clone(), file.clone()))
                .or_default()
                .push(row?);
        }
        lineages.insert((project.clone(), file.clone()), lineage);
    }
    Ok((out, lineages))
}

/// `true` iff `s` is a `#N` collision variant (`base#2`, `base#3`, ...)
/// whose base is either exactly `bare_name` or container-qualified
/// `...::bare_name` / `....bare_name` — the poison condition for the whole
/// base name (see the module doc).
fn is_numbered_variant_of(s: &str, bare_name: &str) -> bool {
    let Some(pos) = s.rfind('#') else {
        return false;
    };
    let (base, digits) = (&s[..pos], &s[pos + 1..]);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    base == bare_name || is_container_qualified(base, bare_name)
}

/// `true` iff `s` ends with `<separator><bare_name>` for a known container
/// separator. Allocation-free: this runs per node, per witness symbol, per
/// separator on every prompt.
fn is_container_qualified(s: &str, bare_name: &str) -> bool {
    s.strip_suffix(bare_name)
        .is_some_and(|head| CONTAINER_SEPARATORS.iter().any(|sep| head.ends_with(sep)))
}

/// Resolve `bare_name` (an unqualified `code_nodes.name`) against the set of
/// witness symbols recorded for its file — see the module doc's binding
/// algorithm. `None` means "no binding" (never stamped, ambiguous, or
/// poisoned by a `#N` collision variant of the same base).
fn resolve_bound_symbol(witness_symbols: &[String], bare_name: &str) -> Option<String> {
    if witness_symbols
        .iter()
        .any(|s| is_numbered_variant_of(s, bare_name))
    {
        return None; // #N collision variant present — abstain entirely.
    }
    let mut suffix_matches: Vec<&String> = witness_symbols
        .iter()
        .filter(|s| s.as_str() == bare_name || is_container_qualified(s, bare_name))
        .collect();
    suffix_matches.dedup();
    match suffix_matches.as_slice() {
        [only] => Some((*only).clone()),
        _ => None, // zero (never stamped) or 2+ (ambiguous) — abstain either way.
    }
}

/// Given conversation/chunk identifiers appearing in search results, resolve
/// their bound witnesses via the code graph and return, per conversation, a
/// `Vec` of `{chunk_id, file, symbol, channel: Demote|Annotate, verdict,
/// receipt_oid}`
/// hits per `witness_verdicts::symbol_verdict_state`'s order-independent
/// two-channel rule (see the module doc's "Two-channel consumption" and
/// that module's "Symbol-level current state"). Conversation ids whose
/// symbols carry no uncancelled negative event are simply absent from the
/// returned map (never an empty `Vec`).
///
/// Cheap by construction: `nodes_for_conversations` uses the
/// `idx_code_nodes_first_conv`/`idx_code_nodes_last_conv` indexes,
/// `witness_symbols_for_file` uses `idx_witness_ledger_lookup`, and
/// `symbol_verdict_state` joins on that same index plus
/// `idx_witness_verdicts_witness` — no table in this path is ever scanned
/// in full.
pub fn witness_verdict_for_chunks(
    conn: &Connection,
    conversation_ids: &[String],
) -> Result<BTreeMap<String, Vec<ChunkWitnessVerdict>>> {
    let mut out: BTreeMap<String, Vec<ChunkWitnessVerdict>> = BTreeMap::new();
    if conversation_ids.is_empty() {
        return Ok(out);
    }
    // One deferred read transaction gives candidate generation selection and
    // verdict-state lookup the same WAL snapshot. A concurrent publisher can
    // complete before or after this read, never between its two decisions.
    let tx = conn.unchecked_transaction()?;
    let candidates: std::collections::HashSet<&str> =
        conversation_ids.iter().map(|s| s.as_str()).collect();

    let w_start = std::time::Instant::now();
    let nodes: Vec<codegraph::WitnessNode> =
        codegraph::witness_nodes_for_conversations(&tx, conversation_ids)?;
    crate::mcp::stage_timing::stage("s_w_nodes", w_start);
    crate::mcp::stage_timing::count("s_w_node_rows", nodes.len() as u64);

    // node -> the input conversation_ids it is attributed to (first and/or
    // last touch; almost always the same single id, but both are checked so
    // neither channel silently loses a match).
    let mut node_convs: Vec<(usize, Vec<&str>)> = Vec::with_capacity(nodes.len());
    for (idx, node) in nodes.iter().enumerate() {
        let mut convs = Vec::new();
        if candidates.contains(node.first_conv_id.as_str()) {
            convs.push(node.first_conv_id.as_str());
        }
        if node.last_conv_id != node.first_conv_id
            && candidates.contains(node.last_conv_id.as_str())
        {
            convs.push(node.last_conv_id.as_str());
        }
        if !convs.is_empty() {
            node_convs.push((idx, convs));
        }
    }

    // Resolve one lineage and candidate set per file, then batch verdict
    // states for every bound anchor. Both phases share the transaction above:
    // (a) witness symbols for each distinct (project,file) selected lineage;
    // (b) verdict states for every symbol-level anchor in those lineages.
    // Binding itself (`resolve_bound_symbol` — exact match, suffix fallback,
    // ambiguity abstention, #N collision poisoning) is unchanged and runs
    // in-memory against (a)'s per-file symbol sets.
    let mut file_keys: Vec<(String, String)> = Vec::new();
    {
        let mut seen: std::collections::HashSet<(&str, &str)> = std::collections::HashSet::new();
        for (idx, _) in &node_convs {
            let node = &nodes[*idx];
            if seen.insert((node.project.as_str(), node.file.as_str())) {
                file_keys.push((node.project.clone(), node.file.clone()));
            }
        }
    }
    let w_start = std::time::Instant::now();
    let (symbols_by_file, lineages) = witness_symbols_for_files(&tx, &file_keys)?;
    crate::mcp::stage_timing::stage("s_w_symbols", w_start);
    let w_start = std::time::Instant::now();

    let mut resolved = Vec::new();
    let mut state_anchors = Vec::new();
    let mut seen_anchors = std::collections::HashSet::new();

    for (idx, convs) in &node_convs {
        let node = &nodes[*idx];
        let key = (node.project.clone(), node.file.clone());
        let empty: Vec<String> = Vec::new();
        let symbols = symbols_by_file.get(&key).unwrap_or(&empty);
        let Some(bound_symbol) = resolve_bound_symbol(symbols, &node.name) else {
            continue; // never stamped, or ambiguous — abstain.
        };

        let source_id = match lineages.get(&key) {
            Some(LineageSelection::Derived(source_id)) => Some(source_id.clone()),
            Some(LineageSelection::Legacy) => None,
            _ => continue,
        };
        let anchor = (
            node.project.clone(),
            node.file.clone(),
            bound_symbol.clone(),
            source_id,
        );
        if seen_anchors.insert(anchor.clone()) {
            state_anchors.push(anchor);
        }
        resolved.push((*idx, convs, bound_symbol));
    }

    let mut states = witness_verdicts::symbol_verdict_states_for_lineages(&tx, &state_anchors)?;
    // Legacy-lineage fallback (annotate channel only): when a file has a
    // rederived-v2 generation, the anchor filter above restricts verdicts to
    // that lineage — silently hiding every verdict recorded on the file's
    // pre-rederivation witnesses (observed live: 545/545 verdicts invisible
    // in search, 2026-08-09). A negative latest event on the SAME
    // (project,file,symbol) in the legacy lineage is still true history for
    // the conversations that produced that code, so it surfaces as an
    // annotation with its receipt — but it is forced onto the Annotate
    // channel: only strictly-current-lineage states may ever demote.
    {
        let missing: Vec<(String, String, String, Option<String>)> = state_anchors
            .iter()
            .filter(|(project, file, symbol, source_id)| {
                source_id.is_some()
                    && !states.contains_key(&(project.clone(), file.clone(), symbol.clone()))
            })
            .map(|(project, file, symbol, _)| (project.clone(), file.clone(), symbol.clone(), None))
            .collect();
        if !missing.is_empty() {
            let legacy = witness_verdicts::symbol_verdict_states_for_lineages(&tx, &missing)?;
            for (key, mut state) in legacy {
                state.channel = witness_verdicts::VerdictChannel::Annotate;
                states.entry(key).or_insert(state);
            }
        }
    }
    crate::mcp::stage_timing::stage("s_w_states", w_start);
    let negative_witness_ids: Vec<i64> = states
        .values()
        .flat_map(|state| state.negative_witness_ids.iter().copied())
        .collect();
    let chunk_bindings =
        witness_verdicts::chunk_bindings_for_witnesses(&tx, &negative_witness_ids)?;

    for (idx, convs, bound_symbol) in resolved {
        let node = &nodes[idx];

        let Some(state) = states.get(&(
            node.project.clone(),
            node.file.clone(),
            bound_symbol.clone(),
        )) else {
            continue; // never audited, or fully reinstated — nothing to report.
        };
        debug_assert!(
            state.representative.verdict.is_negative(),
            "symbol_verdict_states_for_files only surfaces negative representatives"
        );

        let hit = ChunkWitnessVerdict {
            chunk_id: String::new(),
            file: node.file.clone(),
            symbol: Some(bound_symbol.clone()),
            channel: state.channel,
            verdict: state.representative.verdict.as_str(),
            receipt_oid: state.representative.receipt_oid.clone(),
        };
        for conv in convs {
            let mut exact_chunk_ids = BTreeSet::new();
            let mut has_exact_binding = false;
            for witness_id in &state.negative_witness_ids {
                if let Some(bindings) = chunk_bindings.get(witness_id) {
                    has_exact_binding = true;
                    for (chunk_id, conversation_id) in bindings {
                        if conversation_id.as_str() == *conv {
                            exact_chunk_ids.insert(chunk_id.clone());
                        }
                    }
                }
            }
            if has_exact_binding {
                for chunk_id in exact_chunk_ids {
                    let mut bound_hit = hit.clone();
                    bound_hit.chunk_id = chunk_id;
                    out.entry((*conv).to_string()).or_default().push(bound_hit);
                }
            } else {
                out.entry((*conv).to_string())
                    .or_default()
                    .push(hit.clone());
            }
        }
    }

    tx.commit()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The allocating versions this module used to have, kept as the oracle.
    fn old_is_numbered_variant_of(s: &str, bare_name: &str) -> bool {
        let Some(pos) = s.rfind('#') else {
            return false;
        };
        let (base, digits) = (&s[..pos], &s[pos + 1..]);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        base == bare_name
            || CONTAINER_SEPARATORS
                .iter()
                .any(|sep| base.ends_with(format!("{sep}{bare_name}").as_str()))
    }

    fn old_resolve_bound_symbol(witness_symbols: &[String], bare_name: &str) -> Option<String> {
        if witness_symbols
            .iter()
            .any(|s| old_is_numbered_variant_of(s, bare_name))
        {
            return None;
        }
        let mut suffix_matches: Vec<&String> = witness_symbols
            .iter()
            .filter(|s| {
                s.as_str() == bare_name
                    || CONTAINER_SEPARATORS
                        .iter()
                        .any(|sep| s.ends_with(format!("{sep}{bare_name}").as_str()))
            })
            .collect();
        suffix_matches.dedup();
        match suffix_matches.as_slice() {
            [only] => Some((*only).clone()),
            _ => None,
        }
    }

    /// Every symbol built from a small alphabet of names, separators, `#N`
    /// suffixes and near-miss spellings, checked old against new.
    fn generated_symbols() -> Vec<String> {
        let names = ["run", "x", "", "run_all", "É", "a:b"];
        let heads = [
            "", "Foo", "Foo::Bar", "a.b", ":", "::", ".", "Foo:", "Foo::.",
        ];
        let seps = ["", "::", ".", ":", "..", ":::", "-", "_"];
        let tails = ["", "#2", "#10", "#", "#x", "#2#3", "#2a"];
        let mut out = Vec::new();
        for head in heads {
            for sep in seps {
                for name in names {
                    for tail in tails {
                        out.push(format!("{head}{sep}{name}{tail}"));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn allocation_free_matching_equals_the_old_version_over_generated_symbols() {
        let symbols = generated_symbols();
        let bares = ["run", "x", "", "run_all", "É", "a:b", "b", "Bar", "missing"];
        let mut checked = 0usize;
        for bare in bares {
            for s in &symbols {
                assert_eq!(
                    is_numbered_variant_of(s, bare),
                    old_is_numbered_variant_of(s, bare),
                    "is_numbered_variant_of({s:?}, {bare:?})"
                );
                checked += 1;
            }
            // Resolution over sets: singles, pairs, and a rolling window.
            for (i, s) in symbols.iter().enumerate() {
                let sets: [Vec<String>; 3] = [
                    vec![s.clone()],
                    vec![s.clone(), symbols[(i * 7 + 1) % symbols.len()].clone()],
                    symbols.iter().skip(i).take(5).cloned().collect(),
                ];
                for set in &sets {
                    assert_eq!(
                        resolve_bound_symbol(set, bare),
                        old_resolve_bound_symbol(set, bare),
                        "resolve_bound_symbol({set:?}, {bare:?})"
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 100_000, "generated {checked}");
    }
}
