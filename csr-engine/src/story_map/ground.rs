//! Shift Map endpoint and edge grounding against local SQLite tables.
//!
//! Checks parsed [`ShiftEntry`] endpoints and edges against `code_evolution`,
//! `code_nodes`, `code_edges`, and `witness_verdicts` (above the v2 epoch floor).
//! Fails open on any missing table or SQL error so the story pipeline never breaks.

use std::collections::BTreeSet;

use rusqlite::{params, Connection};
use serde::Serialize;

use super::{sig, EdgeOp, Endpoint, ShiftEntry, Side};
use crate::extraction::ast_analysis::lang_from_path_str;
use crate::storage::witness_verdicts::LIVE_FLOOR_META_KEY;
use crate::storage::Storage;

const MAX_EVO_ROWS: usize = 2000;
const MAX_NODE_ROWS: usize = 50;
const MAX_RECEIPTS: usize = 6;

/// Grounded shift entry serialized into `meta["story_map:<conv_id>"]` for the pane.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroundedShift {
    pub sig: String,
    pub kind: String,
    pub grounded: bool,
    pub moved: bool,
    pub liked: bool,
    pub claim: String,
    /// How it worked before / works now, one plain sentence each (5-field lines only).
    /// Absent from the JSON of a map written from a 4-field line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now: Option<String>,
    pub receipts: Vec<String>,
    pub before: Vec<Part>,
    pub after: Vec<Part>,
}

/// An endpoint card or connector operator on one side of a [`GroundedShift`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Part {
    Endpoint {
        scope: String,
        sym: Option<String>,
        mark: Option<String>,
        tier: &'static str,
    },
    Op {
        op: &'static str,
        tier: &'static str,
    },
}

#[derive(Debug, Clone)]
struct EvoRow {
    id: String,
    file_path: String,
    language: String,
    removed_only: Vec<String>,
}

#[derive(Debug, Clone)]
struct NodeMatch {
    id: String,
    first_conv_id: String,
    last_conv_id: String,
}

#[derive(Debug)]
struct EndpointEval {
    verified: bool,
    contradicted: bool,
    receipts: Vec<String>,
    node_ids: Vec<String>,
}

/// Grounds parsed `@shifts` entries against `code_evolution`, `code_nodes`,
/// `code_edges`, and `witness_verdicts`.
///
/// Preserves input order, omits contradicted entries, and never panics or
/// returns an error. Any query failure treats the affected check as unchecked
/// (model-only, never contradicted).
pub fn ground_shifts(
    storage: &Storage,
    project: &str,
    conv_id: &str,
    entries: &[ShiftEntry],
) -> Vec<GroundedShift> {
    if entries.is_empty() {
        return Vec::new();
    }
    storage
        .with_connection(|conn| Ok(ground_with_conn(conn, project, conv_id, entries)))
        .unwrap_or_else(|_| {
            entries
                .iter()
                .map(|e| ungrounded_fallback(project, e))
                .collect()
        })
}

fn ungrounded_fallback(project: &str, entry: &ShiftEntry) -> GroundedShift {
    GroundedShift {
        sig: sig(project, entry),
        kind: entry.kind.as_str().to_string(),
        grounded: false,
        moved: false,
        liked: false,
        claim: entry.claim.clone(),
        was: entry.was.clone(),
        now: entry.now.clone(),
        receipts: Vec::new(),
        before: side_to_unverified_parts(&entry.before),
        after: side_to_unverified_parts(&entry.after),
    }
}

fn side_to_unverified_parts(side: &Option<Side>) -> Vec<Part> {
    let Some(s) = side else {
        return Vec::new();
    };
    let mut parts = vec![endpoint_part(&s.from, false)];
    if let Some((op, ref to)) = s.edge {
        parts.push(Part::Op {
            op: op.as_str(),
            tier: "model",
        });
        parts.push(endpoint_part(to, false));
    }
    parts
}

fn endpoint_part(ep: &Endpoint, verified: bool) -> Part {
    Part::Endpoint {
        scope: ep.scope.clone(),
        sym: ep.sym.clone(),
        mark: ep.mark.map(|c| c.to_string()),
        tier: if verified { "verified" } else { "model" },
    }
}

fn ground_with_conn(
    conn: &Connection,
    project: &str,
    conv_id: &str,
    entries: &[ShiftEntry],
) -> Vec<GroundedShift> {
    let evo_rows = load_evo_rows(conn, conv_id);
    let floor = read_witness_floor(conn);

    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let before_eval = eval_side(conn, project, conv_id, floor, &evo_rows, &entry.before);
        let after_eval = eval_side(conn, project, conv_id, floor, &evo_rows, &entry.after);

        if before_eval.contradicted || after_eval.contradicted {
            continue;
        }

        let grounded = if entry.after.is_some() {
            after_eval.any_verified
        } else {
            before_eval.any_verified
        };

        let receipts = capped_receipts(before_eval.receipts.into_iter().chain(after_eval.receipts));

        out.push(GroundedShift {
            sig: sig(project, entry),
            kind: entry.kind.as_str().to_string(),
            grounded,
            moved: false,
            liked: false,
            claim: entry.claim.clone(),
            was: entry.was.clone(),
            now: entry.now.clone(),
            receipts,
            before: before_eval.parts,
            after: after_eval.parts,
        });
    }
    out
}

/// Deduped, at most `MAX_RECEIPTS`, commit receipts first (they are the strongest), then the
/// edge, node and edit receipts; sorted within each kind so the order is stable.
fn capped_receipts(all: impl Iterator<Item = String>) -> Vec<String> {
    let rank = |r: &str| match r.split(':').next() {
        Some("oid") => 0,
        Some("edge") => 1,
        Some("node") => 2,
        _ => 3,
    };
    let mut set: BTreeSet<(u8, String)> = BTreeSet::new();
    for r in all {
        set.insert((rank(&r), r));
    }
    set.into_iter().map(|(_, r)| r).take(MAX_RECEIPTS).collect()
}

struct SideEval {
    parts: Vec<Part>,
    receipts: Vec<String>,
    any_verified: bool,
    contradicted: bool,
}

fn eval_side(
    conn: &Connection,
    project: &str,
    conv_id: &str,
    floor: i64,
    evo_rows: &[EvoRow],
    side: &Option<Side>,
) -> SideEval {
    let Some(s) = side else {
        return SideEval {
            parts: Vec::new(),
            receipts: Vec::new(),
            any_verified: false,
            contradicted: false,
        };
    };

    let from_ev = eval_endpoint(conn, project, conv_id, floor, evo_rows, &s.from);
    if from_ev.contradicted {
        return SideEval {
            parts: Vec::new(),
            receipts: Vec::new(),
            any_verified: false,
            contradicted: true,
        };
    }

    let mut receipts = from_ev.receipts.clone();
    let mut any_verified = from_ev.verified;
    let mut parts = vec![endpoint_part(&s.from, from_ev.verified)];

    if let Some((op, ref to)) = s.edge {
        let to_ev = eval_endpoint(conn, project, conv_id, floor, evo_rows, to);
        if to_ev.contradicted {
            return SideEval {
                parts: Vec::new(),
                receipts: Vec::new(),
                any_verified: false,
                contradicted: true,
            };
        }
        any_verified = any_verified || to_ev.verified;
        receipts.extend(to_ev.receipts.iter().cloned());

        let edge_rcpts = check_edge(conn, op, &from_ev, &to_ev);
        let op_verified = !edge_rcpts.is_empty();
        receipts.extend(edge_rcpts);

        parts.push(Part::Op {
            op: op.as_str(),
            tier: if op_verified { "verified" } else { "model" },
        });
        parts.push(endpoint_part(to, to_ev.verified));
    }

    SideEval {
        parts,
        receipts,
        any_verified,
        contradicted: false,
    }
}

fn eval_endpoint(
    conn: &Connection,
    project: &str,
    conv_id: &str,
    floor: i64,
    evo_rows: &[EvoRow],
    ep: &Endpoint,
) -> EndpointEval {
    let mut receipts: Vec<String> = Vec::new();
    let mut removed_in_evo = false;

    // 1. code_evolution check (file-level touch alone grounds the endpoint).
    for row in evo_rows {
        if file_matches_scope(&row.file_path, &ep.scope) {
            receipts.push(format_evo_receipt(&row.id));
            if let Some(ref sym) = ep.sym {
                if row.language != "text" && row.removed_only.iter().any(|s| s == sym) {
                    removed_in_evo = true;
                }
            }
        }
    }

    // 2. code_nodes check (only when sym is Some).
    let mut node_ids: Vec<String> = Vec::new();
    let mut node_seen_elsewhere = false;
    let mut node_query_ok = true;

    if let Some(ref sym) = ep.sym {
        match query_matching_nodes(conn, project, sym, &ep.scope) {
            Ok(nodes) => {
                for n in nodes {
                    node_ids.push(n.id.clone());
                    if !conv_id.is_empty()
                        && (n.last_conv_id == conv_id || n.first_conv_id == conv_id)
                    {
                        receipts.push(format_node_receipt(&n.id));
                    } else {
                        node_seen_elsewhere = true;
                    }
                }
            }
            Err(_) => {
                node_query_ok = false;
            }
        }
    }

    // 3. witness_verdicts check (must be bound to this conversation).
    if let Ok(oids) =
        query_witness_verdicts(conn, project, conv_id, floor, &ep.scope, ep.sym.as_deref())
    {
        for oid in oids {
            receipts.push(format_oid_receipt(&oid));
        }
    }

    // Contradiction check B: mark == '-', sym is Some, still live in code_nodes for
    // (project, name=sym, file suffix match), and NOT listed in any *_removed column
    // of this conversation's code_evolution rows for that file.
    if ep.mark == Some('-') && ep.sym.is_some() && !node_ids.is_empty() && !removed_in_evo {
        return EndpointEval {
            verified: false,
            contradicted: true,
            receipts: Vec::new(),
            node_ids,
        };
    }

    let verified = !receipts.is_empty();
    if verified {
        return EndpointEval {
            verified: true,
            contradicted: false,
            receipts,
            node_ids,
        };
    }

    // Contradiction check A: unverified endpoint whose scope looks like a supported
    // source file, with an edit mark ('+' | '~' | '-'), and not seen elsewhere in
    // the project's code_nodes or witness_ledger.
    let is_edit_mark = matches!(ep.mark, Some('+' | '~' | '-'));
    if is_edit_mark && is_supported_source_scope(&ep.scope) {
        let seen = if !node_query_ok {
            // Query failed -> fail open (unchecked, never contradicted).
            true
        } else if node_seen_elsewhere {
            true
        } else {
            seen_elsewhere_in_project(conn, project, &ep.scope, ep.sym.as_deref()).unwrap_or(true)
        };
        if !seen {
            return EndpointEval {
                verified: false,
                contradicted: true,
                receipts: Vec::new(),
                node_ids,
            };
        }
    }

    EndpointEval {
        verified: false,
        contradicted: false,
        receipts: Vec::new(),
        node_ids,
    }
}

/// Checks whether `file` matches `scope` by exact match, `"/" + scope` suffix,
/// or (when `scope` has no `/` and no `.`) basename stem match.
pub(crate) fn file_matches_scope(file: &str, scope: &str) -> bool {
    if file == scope {
        return true;
    }
    if file.len() > scope.len() {
        let split_at = file.len() - scope.len();
        if file.is_char_boundary(split_at)
            && &file[split_at..] == scope
            && file.as_bytes()[split_at - 1] == b'/'
        {
            return true;
        }
    }
    if !scope.contains('/') && !scope.contains('.') {
        let base = file.rsplit('/').next().unwrap_or(file);
        if let Some((stem, _ext)) = base.rsplit_once('.') {
            if !stem.is_empty() && stem == scope {
                return true;
            }
        } else if base == scope {
            return true;
        }
    }
    false
}

/// A scope looks like a source file when it has a `.ext` recognized by
/// `extraction::ast_analysis::lang_from_path_str`.
fn is_supported_source_scope(scope: &str) -> bool {
    let base = scope.rsplit('/').next().unwrap_or(scope);
    base.contains('.') && lang_from_path_str(base).is_some()
}

fn format_evo_receipt(id: &str) -> String {
    let hex_part = id.strip_prefix("evo_").unwrap_or(id);
    let token = hex_part.split('_').next().unwrap_or(hex_part);
    let short: String = token.chars().take(8).collect();
    format!("evo:{short}")
}

fn format_node_receipt(id: &str) -> String {
    let short: String = id.chars().take(8).collect();
    format!("node:{short}")
}

fn format_oid_receipt(oid: &str) -> String {
    let short: String = oid.chars().take(7).collect();
    format!("oid:{short}")
}

fn format_edge_receipt(src_id: &str, dst_id: &str) -> String {
    let s4: String = src_id.chars().take(4).collect();
    let d4: String = dst_id.chars().take(4).collect();
    format!("edge:{s4}_{d4}")
}

fn parse_json_str_list(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

fn load_evo_rows(conn: &Connection, conv_id: &str) -> Vec<EvoRow> {
    if conv_id.is_empty() {
        return Vec::new();
    }
    let sql = "SELECT id, file_path, language,
                      functions_added, functions_removed,
                      types_added, types_removed,
                      imports_added, imports_removed
               FROM code_evolution
               WHERE session_id = ?1
               ORDER BY timestamp
               LIMIT ?2";
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![conv_id, MAX_EVO_ROWS as i64], |r| {
        let id: String = r.get(0)?;
        let file_path: String = r.get(1)?;
        let language: String = r.get::<_, Option<String>>(2)?.unwrap_or_default();
        let fr: String = r.get::<_, Option<String>>(4)?.unwrap_or_default();
        let tr: String = r.get::<_, Option<String>>(6)?.unwrap_or_default();
        let ir: String = r.get::<_, Option<String>>(8)?.unwrap_or_default();

        let mut removed_only = Vec::new();
        if language != "text" {
            for col in [&fr, &tr, &ir] {
                removed_only.extend(parse_json_str_list(col));
            }
        }
        Ok(EvoRow {
            id,
            file_path,
            language,
            removed_only,
        })
    }) else {
        return Vec::new();
    };
    rows.filter_map(|r| r.ok()).collect()
}

fn read_witness_floor(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT CAST(value AS INTEGER) FROM meta WHERE key = ?1",
        params![LIVE_FLOOR_META_KEY],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

fn query_matching_nodes(
    conn: &Connection,
    project: &str,
    sym: &str,
    scope: &str,
) -> rusqlite::Result<Vec<NodeMatch>> {
    let mut stmt = conn.prepare(
        "SELECT id, file, first_conv_id, last_conv_id
         FROM code_nodes
         WHERE project = ?1 AND name = ?2
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![project, sym, MAX_NODE_ROWS as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        ))
    })?;
    let mut matches = Vec::new();
    for row in rows {
        let (id, file, first_conv_id, last_conv_id) = row?;
        if file_matches_scope(&file, scope) {
            matches.push(NodeMatch {
                id,
                first_conv_id,
                last_conv_id,
            });
        }
    }
    Ok(matches)
}

fn query_witness_verdicts(
    conn: &Connection,
    project: &str,
    conv_id: &str,
    floor: i64,
    scope: &str,
    sym: Option<&str>,
) -> rusqlite::Result<Vec<String>> {
    if conv_id.is_empty() {
        return Ok(Vec::new());
    }
    let is_stem = !scope.contains('/') && !scope.contains('.');
    let mut stmt = conn.prepare(
        "SELECT l.file, l.symbol, v.receipt_oid
         FROM witness_verdicts v
         JOIN witness_ledger l ON l.id = v.witness_id
         WHERE l.project = ?1
           AND v.id > ?2
           AND v.receipt_oid IS NOT NULL
           AND v.receipt_oid != ''
           AND v.id = (SELECT MAX(v2.id) FROM witness_verdicts v2 WHERE v2.witness_id = v.witness_id)
           AND (?3 = 1 OR l.file = ?4 OR substr(l.file, -(length(?4) + 1)) = '/' || ?4)
           AND (?5 IS NULL OR l.symbol = ?5)
           AND EXISTS (
               SELECT 1
               FROM witness_chunk_bindings b
               JOIN chunks c ON c.id = b.chunk_id
               WHERE b.witness_id = l.id
                 AND c.conversation_id = ?6
           )
         LIMIT 50",
    )?;
    let rows = stmt.query_map(
        params![project, floor, is_stem as i64, scope, sym, conv_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?;
    let mut oids = Vec::new();
    for row in rows {
        let (file, row_sym, oid) = row?;
        if !file_matches_scope(&file, scope) {
            continue;
        }
        if let Some(s) = sym {
            if row_sym.as_deref() != Some(s) {
                continue;
            }
        }
        oids.push(oid);
    }
    Ok(oids)
}

fn seen_elsewhere_in_project(
    conn: &Connection,
    project: &str,
    scope: &str,
    sym: Option<&str>,
) -> rusqlite::Result<bool> {
    let is_stem = !scope.contains('/') && !scope.contains('.');

    if let Some(s) = sym {
        // Check code_nodes by (project, name) + suffix match.
        let nodes = query_matching_nodes(conn, project, s, scope)?;
        if !nodes.is_empty() {
            return Ok(true);
        }
        // Check witness_ledger by (project, symbol) + suffix match.
        let mut stmt = conn.prepare(
            "SELECT file FROM witness_ledger
             WHERE project = ?1 AND symbol = ?2
               AND (?3 = 1 OR file = ?4 OR substr(file, -(length(?4) + 1)) = '/' || ?4)
             LIMIT 50",
        )?;
        let rows = stmt.query_map(params![project, s, is_stem as i64, scope], |r| {
            r.get::<_, String>(0)
        })?;
        for r in rows {
            if file_matches_scope(&r?, scope) {
                return Ok(true);
            }
        }
        Ok(false)
    } else {
        // File-only check in code_nodes.
        let mut stmt = conn.prepare(
            "SELECT DISTINCT file FROM code_nodes
             WHERE project = ?1
               AND (?2 = 1 OR file = ?3 OR substr(file, -(length(?3) + 1)) = '/' || ?3)
             LIMIT 200",
        )?;
        let rows = stmt.query_map(params![project, is_stem as i64, scope], |r| {
            r.get::<_, String>(0)
        })?;
        for r in rows {
            if file_matches_scope(&r?, scope) {
                return Ok(true);
            }
        }
        // File-only check in witness_ledger.
        let mut wstmt = conn.prepare(
            "SELECT DISTINCT file FROM witness_ledger
             WHERE project = ?1
               AND (?2 = 1 OR file = ?3 OR substr(file, -(length(?3) + 1)) = '/' || ?3)
             LIMIT 200",
        )?;
        let wrows = wstmt.query_map(params![project, is_stem as i64, scope], |r| {
            r.get::<_, String>(0)
        })?;
        for r in wrows {
            if file_matches_scope(&r?, scope) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn check_edge(
    conn: &Connection,
    op: EdgeOp,
    from_ev: &EndpointEval,
    to_ev: &EndpointEval,
) -> Vec<String> {
    if from_ev.node_ids.is_empty() || to_ev.node_ids.is_empty() {
        return Vec::new();
    }
    let Ok(mut stmt) =
        conn.prepare("SELECT 1 FROM code_edges WHERE src_id = ?1 AND dst_id = ?2 LIMIT 1")
    else {
        return Vec::new();
    };

    let mut receipts = Vec::new();
    for a in &from_ev.node_ids {
        for b in &to_ev.node_ids {
            let forward = stmt.query_row(params![a, b], |_| Ok(())).is_ok();
            if forward {
                receipts.push(format_edge_receipt(a, b));
                return receipts;
            }
            if op == EdgeOp::Flows {
                let reverse = stmt.query_row(params![b, a], |_| Ok(())).is_ok();
                if reverse {
                    receipts.push(format_edge_receipt(b, a));
                    return receipts;
                }
            }
        }
    }
    receipts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::story_map::parse_shift_line;

    fn parse1(line: &str) -> ShiftEntry {
        parse_shift_line(line).expect("valid shift line")
    }

    #[allow(clippy::too_many_arguments)]
    fn seed_evo(
        storage: &Storage,
        id: &str,
        session_id: &str,
        file_path: &str,
        language: &str,
        fa: &str,
        fr: &str,
    ) {
        storage
            .with_connection(|c| {
                c.execute(
                    "INSERT INTO code_evolution (
                        id, session_id, project_name, file_path, language,
                        functions_added, functions_removed
                    ) VALUES (?1, ?2, 'csr', ?3, ?4, ?5, ?6)",
                    params![id, session_id, file_path, language, fa, fr],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn was_and_now_ride_through_grounding_with_the_shift() {
        let storage = Storage::open_memory().unwrap();
        seed_evo(
            &storage,
            "evo_abcd1234_1760400",
            "c1",
            "/repo/docs/architecture.md",
            "text",
            "[]",
            "[]",
        );
        let five =
            parse1("shift|-|docs/architecture.md~|The old way was slow.|The new way is fast.");
        let four = parse1("risk|-|docs/architecture.md~|A four-field claim");
        let got = ground_shifts(&storage, "csr", "c1", &[five.clone(), four.clone()]);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].was.as_deref(), Some("The old way was slow."));
        assert_eq!(got[0].now.as_deref(), Some("The new way is fast."));
        assert_eq!(got[0].claim, "The new way is fast.");
        assert_eq!((got[1].was.clone(), got[1].now.clone()), (None, None));
        // The fail-open path keeps them too.
        let fallback = ungrounded_fallback("csr", &five);
        assert_eq!(fallback.was, five.was);
        assert_eq!(fallback.now, five.now);
    }
}
