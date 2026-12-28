use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Result;

use crate::format;
use crate::search::cross_project;
use crate::storage::Storage;

use super::super::tool_guards as guards;
use super::{csr_text_notes, live_session_id, overfetch, sink_session_chunks};

/// Attach the WP2 Stage 2 two-channel attribution render string
/// (`Storage::code_attribution_for_node`) onto every node in `nodes`, in
/// place. Per-node lookup errors fail soft to "unattributed" — a single
/// storage hiccup must never blank an entire result set or fall back to
/// `first_conv_id`.
fn attach_attribution(storage: &Arc<Storage>, nodes: &mut [crate::storage::codegraph::NodeRow]) {
    for n in nodes.iter_mut() {
        if n.id.is_empty() {
            n.attribution = "unattributed".to_string();
            continue;
        }
        n.attribution = storage
            .code_attribution_for_node(&n.id)
            .unwrap_or_else(|_| "unattributed".to_string());
    }
}

/// File ledger (§8b) — deterministic, immutable per-file dossier built from the
/// code graph + code_evolution. FTS5 is only a secondary fallback when the file
/// has no graph/evolution history.
pub async fn search_by_file(
    storage: &Arc<Storage>,
    file_path: &str,
    limit: usize,
    project: Option<&str>,
) -> Result<String> {
    search_by_file_with_map(
        storage,
        file_path,
        limit,
        project,
        crate::codemap::disabled(),
    )
    .await
}

/// Paths of the code map's `<code_map>` section for a file lookup.
const CODE_MAP_PATH_CAP: usize = 10;
/// Definitions of the code map's `<code_map>` section for a symbol lookup.
const CODE_MAP_DEFINITION_CAP: usize = 10;

/// Which repos of the code map a tool call may show: those of one explicit
/// project, its family aliases included. `None` = every repo.
#[derive(Clone, Copy)]
struct MapScope<'a> {
    project: &'a str,
    family_projects: &'a [String],
}

impl<'a> MapScope<'a> {
    /// A scope for an explicit, specific project; none for an empty or `all` one.
    fn for_project(project: &'a str, family_projects: &'a [String]) -> Option<Self> {
        (!project.is_empty() && !project.eq_ignore_ascii_case("all")).then_some(Self {
            project,
            family_projects,
        })
    }

    /// The map repos whose checkout or worktree directory name is the project,
    /// a family alias of it, or in the family list.
    fn repos(&self, conn: &rusqlite::Connection) -> Result<crate::codemap::RepoScope> {
        crate::codemap::repos_matching(conn, &|label| {
            label == self.project
                || self.family_projects.iter().any(|f| f == label)
                || cross_project::same_project_family(self.project, label)
        })
    }
}

/// The code map's answer for a file argument: the formatted `<code_map>` section
/// and how many distinct views hold the matched paths. `None` when the code map
/// is off, its tables are missing, or nothing matches. Read-only; any storage
/// error counts as "no answer", never as a failure of the tool.
fn code_map_file_section(
    storage: &Arc<Storage>,
    arg: &str,
    map_off: bool,
    scope: Option<MapScope<'_>>,
) -> Option<(String, usize)> {
    if map_off || arg.trim().is_empty() {
        return None;
    }
    let lookup = storage
        .with_connection(|conn| {
            let repos = scope.map(|s| s.repos(conn)).transpose()?;
            crate::codemap::lookup_files_scoped(conn, arg, CODE_MAP_PATH_CAP, repos.as_ref())
        })
        .ok()?;
    if lookup.files.is_empty() {
        return None;
    }
    let views: HashSet<&str> = lookup
        .files
        .iter()
        .flat_map(|f| f.presence.iter().map(|p| p.worktree_path.as_str()))
        .collect();
    Some((
        format::format_code_map_files(&lookup.files, lookup.total_paths),
        views.len(),
    ))
}

/// The code map's definitions named exactly `symbol`, formatted as a
/// `<code_map>` section. `None` when off, missing tables, or no definition.
fn code_map_definitions_section(
    storage: &Arc<Storage>,
    symbol: &str,
    map_off: bool,
    scope: Option<MapScope<'_>>,
) -> Option<String> {
    if map_off || symbol.trim().is_empty() {
        return None;
    }
    let hits = storage
        .with_connection(|conn| {
            let repos = scope.map(|s| s.repos(conn)).transpose()?;
            crate::codemap::query_exact_scoped(
                conn,
                symbol.trim(),
                CODE_MAP_DEFINITION_CAP,
                repos.as_ref(),
            )
        })
        .ok()?;
    (!hits.is_empty()).then(|| format::format_code_map_definitions(&hits))
}

/// [`search_by_file`] with the code-map switch injectable, so tests need not
/// touch the process environment.
pub(in crate::mcp) async fn search_by_file_with_map(
    storage: &Arc<Storage>,
    file_path: &str,
    limit: usize,
    project: Option<&str>,
    map_off: bool,
) -> Result<String> {
    // The code-graph ledger (`code_nodes`/`code_evolution`/
    // `code_graph_file_state`) filters by an exact `project` match — no
    // family-alias widening like `family_chunk_ids` gives the chunk search
    // tools. Defaulting an *omitted* project to the caller's
    // `CLAUDE_PROJECT_DIR` family name the way those tools do would narrow
    // this ledger down to just that one project name and silently drop
    // everything filed under a family alias (e.g. `claude-self-reflect`'s
    // `claude-self-reflect-csr-engine` code nodes) — strictly worse than
    // before this tool was scoped at all, since an omitted project used to
    // run fully unscoped. Only an *explicit, specific* project narrows the
    // ledger; omitted or `"all"` stays global, exactly as before the
    // CLAUDE_PROJECT_DIR default-scope fallback existed.
    let proj = match project {
        Some(p) if !p.is_empty() && !p.eq_ignore_ascii_case("all") => p.to_string(),
        _ => String::new(),
    };

    let mut ledger = storage.code_file_ledger(&proj, file_path)?;
    let map = code_map_file_section(
        storage,
        file_path,
        map_off,
        MapScope::for_project(&proj, &[]),
    );
    if !ledger.symbols.is_empty() || !ledger.timeline.is_empty() {
        attach_attribution(storage, &mut ledger.symbols);
        let mut out = format::format_file_ledger(&ledger);
        if let Some((section, _)) = &map {
            out.push('\n');
            out.push_str(section);
        }
        return Ok(out);
    }

    // Secondary enrichment: fall back to FTS5 over chunk content. The ledger
    // is empty here, but that is not the same as "never extracted": a
    // supported-language file with no definitions and no recorded edits is
    // indexed and legitimately empty. Report the real state so the caller can
    // tell a coverage gap from an honest absence.
    // The path is matched as one phrase of its tokens (`csr engine src storage
    // mod rs`), not as free-text words: those fold a path into a single token
    // no chunk holds.
    // With a live session the window is wider than the page, so its sunk hits
    // can give their places to others; without one it is exactly `limit`.
    let live = live_session_id();
    let window = if live.is_some() {
        overfetch(limit)
    } else {
        limit
    };
    let hits = match crate::storage::queries::fts5_path_expr(file_path) {
        Some(expr) => storage.fts5_search_expr(&expr, window, project)?,
        None => Vec::new(),
    };
    let chunks: Vec<_> = hits.into_iter().map(|(chunk, _, _)| chunk).collect();
    let notes = csr_text_notes(storage, &chunks);
    // CSR-text rows after the clean ones, order kept inside each group
    let (clean, csr): (Vec<_>, Vec<_>) = chunks
        .into_iter()
        .partition(|chunk| !notes.contains_key(&chunk.id));
    let mut chunks: Vec<_> = clean.into_iter().chain(csr).collect();
    sink_session_chunks(&mut chunks, storage, live.as_deref(), file_path);
    chunks.truncate(limit);
    let Some((section, views)) = map else {
        return Ok(format::format_file_results(
            &chunks,
            file_path,
            ledger.indexed,
            &notes,
        ));
    };
    if chunks.is_empty() {
        // No conversation touched the file, but the code map holds it.
        return Ok(format::format_file_map_only(
            file_path,
            ledger.indexed,
            views,
            &section,
        ));
    }
    let mut out = format::format_file_results(&chunks, file_path, ledger.indexed, &notes);
    out.push('\n');
    out.push_str(&section);
    Ok(out)
}

/// Code-graph query: neighbors | callers | callees (no transitive impact in v1).
pub async fn code_graph(
    storage: &Arc<Storage>,
    symbol: Option<&str>,
    file: Option<&str>,
    mode: &str,
    limit: usize,
) -> Result<String> {
    let project = cross_project::resolve_current_project().unwrap_or_default();
    let mut family_projects: Vec<String> = storage
        .with_connection(crate::storage::codegraph::project_names)?
        .into_iter()
        .filter(|candidate| {
            project.is_empty() || cross_project::same_project_family(&project, candidate)
        })
        .collect();
    family_projects.sort();
    family_projects.dedup();
    if !project.is_empty() && !family_projects.contains(&project) {
        family_projects.push(project.clone());
    }
    code_graph_for_projects(
        storage,
        symbol,
        file,
        mode,
        limit,
        &project,
        &family_projects,
    )
}

pub(super) fn code_graph_for_projects(
    storage: &Arc<Storage>,
    symbol: Option<&str>,
    file: Option<&str>,
    mode: &str,
    limit: usize,
    project: &str,
    family_projects: &[String],
) -> Result<String> {
    code_graph_with_map(
        storage,
        symbol,
        file,
        mode,
        limit,
        project,
        family_projects,
        crate::codemap::disabled(),
    )
}

/// [`code_graph_for_projects`] plus the code map: its definitions of the exact
/// symbol name (or its entry for the file) are appended to the graph answer, and
/// replace the empty answer when the conversation code graph does not know the
/// target. `map_off` is the injectable kill switch.
#[allow(clippy::too_many_arguments)]
pub(in crate::mcp) fn code_graph_with_map(
    storage: &Arc<Storage>,
    symbol: Option<&str>,
    file: Option<&str>,
    mode: &str,
    limit: usize,
    project: &str,
    family_projects: &[String],
    map_off: bool,
) -> Result<String> {
    let (graph_knows, graph_out) =
        code_graph_core(storage, symbol, file, mode, limit, project, family_projects)?;
    if map_off {
        return Ok(graph_out);
    }
    // A specific project sees only its own repos in the map, as the graph does.
    let scope = MapScope::for_project(project, family_projects);
    // A symbol wins over a file, as in `resolve_node_id`.
    let section = match (
        symbol.filter(|s| !s.trim().is_empty()),
        file.filter(|f| !f.trim().is_empty()),
    ) {
        (Some(s), _) => code_map_definitions_section(storage, s, map_off, scope),
        (None, Some(f)) => {
            code_map_file_section(storage, f, map_off, scope).map(|(section, _)| section)
        }
        (None, None) => None,
    };
    let Some(section) = section else {
        return Ok(graph_out);
    };
    if graph_knows {
        return Ok(format!("{graph_out}\n{section}"));
    }
    let target_label = symbol.or(file).unwrap_or("");
    let shown_mode = match mode {
        "callers" | "callees" => mode,
        _ => "neighbors",
    };
    Ok(format::format_code_graph_from_map(
        shown_mode,
        target_label,
        &section,
    ))
}

/// The conversation code graph's answer, and whether the graph knows the target
/// at all (false when no node resolves, or a callers lookup finds nothing for a
/// symbol the graph has no node for).
fn code_graph_core(
    storage: &Arc<Storage>,
    symbol: Option<&str>,
    file: Option<&str>,
    mode: &str,
    limit: usize,
    project: &str,
    family_projects: &[String],
) -> Result<(bool, String)> {
    let target_label = symbol.or(file).unwrap_or("").to_string();

    match mode {
        "callers" => {
            let name = match symbol {
                Some(s) if !s.is_empty() => s,
                _ => {
                    return Ok((
                        false,
                        format::format_code_graph(mode, &target_label, &[], &[]),
                    ))
                }
            };
            let mut nodes = storage.with_connection(|conn| {
                crate::storage::codegraph::query_callers_in_projects(
                    conn,
                    name,
                    family_projects,
                    guards::fetch_limit(limit),
                )
            })?;
            guards::keep_real_nodes(&mut nodes, limit);
            attach_attribution(storage, &mut nodes);
            let knows = !nodes.is_empty()
                || resolve_node_id(storage, symbol, file, project, family_projects)?.is_some();
            Ok((
                knows,
                format::format_code_graph(mode, &target_label, &nodes, &[]),
            ))
        }
        "callees" => {
            let node_id = match resolve_node_id(storage, symbol, file, project, family_projects)? {
                Some(id) => id,
                None => {
                    return Ok((
                        false,
                        format::format_code_graph(mode, &target_label, &[], &[]),
                    ))
                }
            };
            let mut nodes = storage.with_connection(|conn| {
                crate::storage::codegraph::query_callees_in_projects(
                    conn,
                    &node_id,
                    family_projects,
                    guards::fetch_limit(limit),
                )
            })?;
            guards::keep_real_nodes(&mut nodes, limit);
            attach_attribution(storage, &mut nodes);
            Ok((
                true,
                format::format_code_graph(mode, &target_label, &nodes, &[]),
            ))
        }
        _ => {
            // Default: neighbors (1-hop, both directions).
            let node_id = match resolve_node_id(storage, symbol, file, project, family_projects)? {
                Some(id) => id,
                None => {
                    return Ok((
                        false,
                        format::format_code_graph("neighbors", &target_label, &[], &[]),
                    ))
                }
            };
            let mut neighbors = storage.with_connection(|conn| {
                crate::storage::codegraph::query_neighbors_in_projects(
                    conn,
                    &node_id,
                    family_projects,
                    None,
                    guards::fetch_limit(limit),
                )
            })?;
            guards::keep_real_edges(&mut neighbors, limit);
            for ne in neighbors.iter_mut() {
                ne.node.attribution = if ne.node.id.is_empty() {
                    "unattributed".to_string()
                } else {
                    storage
                        .code_attribution_for_node(&ne.node.id)
                        .unwrap_or_else(|_| "unattributed".to_string())
                };
            }
            Ok((
                true,
                format::format_code_graph("neighbors", &target_label, &[], &neighbors),
            ))
        }
    }
}

/// Resolve a symbol/file to a single best node id (highest rank).
pub(super) fn resolve_node_id(
    storage: &Arc<Storage>,
    symbol: Option<&str>,
    file: Option<&str>,
    project: &str,
    family_projects: &[String],
) -> Result<Option<String>> {
    if let Some(s) = symbol.filter(|s| !s.is_empty()) {
        let mut nodes = storage.code_nodes_by_name(s, "", i64::MAX as usize)?;
        nodes.retain(|node| !guards::is_scratch_path(&node.file));
        if !family_projects.is_empty() {
            nodes.retain(|node| family_projects.contains(&node.project));
            // `code_nodes_by_name` is already rank-descending. Stable sorting
            // only promotes an exact-project definition over equally valid
            // aliases without disturbing rank order inside either group.
            nodes.sort_by_key(|node| node.project != project);
        }
        return Ok(nodes.into_iter().next().map(|n| n.id));
    }
    if let Some(f) = file.filter(|f| !f.is_empty()) {
        let mut nodes = storage.all_code_nodes()?;
        nodes.retain(|node| {
            node.kind != "module"
                && !guards::is_scratch_path(&node.file)
                && (node.file == f || node.file.ends_with(f))
                && (family_projects.is_empty() || family_projects.contains(&node.project))
        });
        nodes.sort_by_key(|node| node.project != project);
        return Ok(nodes.into_iter().next().map(|n| n.id));
    }
    Ok(None)
}
