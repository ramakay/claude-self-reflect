//! The `csr_transcript` tool body. Lives here so `tools.rs` stays under the file-size cap;
//! `tools.rs` re-exports both entry points.

use std::path::Path;

use anyhow::Result;

use super::tools::ConversationLookup;
use crate::format;
use crate::storage::Storage;

/// Locate the JSONL file for a conversation. When the JSONL is gone but the
/// transcript mirror (under `data_dir`) still has it, point at the mirror copy
/// and say how to read it.
pub fn get_full_conversation(
    projects_dir: &Path,
    data_dir: Option<&Path>,
    conversation_id: &str,
    project: Option<&str>,
) -> String {
    get_full_conversation_with_db(projects_dir, data_dir, None, conversation_id, project)
}

/// [`get_full_conversation`], and when neither the JSONL nor the mirror copy
/// exists, answer from the session's indexed chunks in `db`: the rebuilt text
/// under a header that says it is lossy, cut at the same cap `csr_transcript`
/// uses. A session only the registry knows gets a registry-aware error.
pub fn get_full_conversation_with_db(
    projects_dir: &Path,
    data_dir: Option<&Path>,
    db: Option<&Storage>,
    conversation_id: &str,
    project: Option<&str>,
) -> String {
    use super::tools::{find_conversation_file, find_mirrored_conversation};
    use crate::transcript::chunks::{self, DbLookup};
    let mut lookup = find_conversation_file(projects_dir, conversation_id, project);
    if let (ConversationLookup::NotFound, Some(data)) = (&lookup, data_dir) {
        lookup = crate::import::agent_transcripts::lookup(Some(data), conversation_id, project)
            .unwrap_or_else(|| find_mirrored_conversation(data, conversation_id, project));
    }
    let body = match lookup {
        ConversationLookup::Found(path, project_name)
            if path.extension().is_some_and(|ext| ext == "zst") =>
        {
            format::format_mirrored_conversation(
                conversation_id,
                &path.to_string_lossy(),
                &project_name,
            )
        }
        ConversationLookup::Found(path, project_name) => format::format_full_conversation(
            conversation_id,
            Some(&path.to_string_lossy()),
            Some(&project_name),
        ),
        ConversationLookup::NotFound => {
            match db.map(|d| chunks::lookup(d, conversation_id, project)) {
                Some(DbLookup::Rebuilt(rebuilt)) => {
                    chunks::full_conversation_text(&rebuilt, FULL_CONVERSATION_BUDGET_BYTES)
                }
                Some(DbLookup::Known(known)) => chunks::known_message(&known, false),
                Some(DbLookup::Ambiguous(candidates)) => {
                    format_ambiguous_conversation(conversation_id, &candidates)
                }
                Some(DbLookup::Unknown) | None => {
                    format::format_full_conversation(conversation_id, None, None)
                }
            }
        }
        ConversationLookup::Ambiguous(candidates) => {
            format_ambiguous_conversation(conversation_id, &candidates)
        }
    };
    crate::bridge::runs::annotate(data_dir, conversation_id, body, false)
}

/// Same envelope style as `format::format_full_conversation`'s not-found
/// branch, for the ambiguous-substring-match case (finding 5): list every
/// distinct candidate instead of silently picking whichever the filesystem
/// happened to enumerate first. Kept local to this module (not added to
/// `crate::format`, which is out of scope for this fix) but mirrors its
/// XML-ish shape for consistency.
fn format_ambiguous_conversation(conversation_id: &str, candidates: &[(String, String)]) -> String {
    let listing = candidates
        .iter()
        .map(|(id, project)| format!("  <candidate id=\"{id}\" project=\"{project}\"/>"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "<conversation_file>\n<error>Conversation ID '{conversation_id}' is ambiguous: {} files match this substring.</error>\n<candidates>\n{listing}\n</candidates>\n<suggestion>Use a longer/more specific id, or pass --project to narrow the search.</suggestion>\n</conversation_file>",
        candidates.len()
    )
}

/// Bytes of rebuilt text `get_full_conversation` returns: under the 20 KB cap,
/// room left for the closing envelope and the `csr_transcript` hint.
const FULL_CONVERSATION_BUDGET_BYTES: usize = 18_000;

/// Server-side cap on `csr_transcript`'s response, applied regardless of the
/// caller's requested `budget_chars` — bounds a misbehaving/huge request
/// against the MCP response size, matching the design doc's "token budget
/// enforced server-side" (Option C rationale).
const MCP_TRANSCRIPT_MAX_BUDGET_CHARS: usize = crate::transcript::MAX_BUDGET_CHARS;

/// Thin wrapper over [`crate::transcript::run`] for the `csr_transcript` MCP
/// tool: validate the view/role/turns strings (never panics on a bad one —
/// same fail-honest posture as the CLI, but returns the message as `Ok`
/// content instead of exiting the process), clamp the budget, and dispatch
/// through the exact same core the CLI uses.
#[allow(clippy::too_many_arguments)]
pub fn transcript(
    projects_dir: &Path,
    data_dir: Option<&Path>,
    session: &str,
    view: &str,
    project: Option<&str>,
    role: Option<&str>,
    turns: Option<&str>,
    last: Option<usize>,
    grep: Option<&str>,
    tool: Option<&str>,
    json: bool,
    budget_chars: Option<usize>,
    sidechains: bool,
    include_system: bool,
    result_chars: Option<usize>,
) -> Result<String> {
    transcript_with_db(
        projects_dir,
        data_dir,
        None,
        session,
        view,
        project,
        role,
        turns,
        last,
        grep,
        tool,
        json,
        budget_chars,
        sidechains,
        include_system,
        result_chars,
        None,
    )
}

/// [`transcript`], answering from the indexed chunks in `db` when the JSONL and
/// the mirror copy are both gone.
#[allow(clippy::too_many_arguments)]
pub fn transcript_with_db(
    projects_dir: &Path,
    data_dir: Option<&Path>,
    db: Option<&Storage>,
    session: &str,
    view: &str,
    project: Option<&str>,
    role: Option<&str>,
    turns: Option<&str>,
    last: Option<usize>,
    grep: Option<&str>,
    tool: Option<&str>,
    json: bool,
    budget_chars: Option<usize>,
    sidechains: bool,
    include_system: bool,
    result_chars: Option<usize>,
    offset: Option<usize>,
) -> Result<String> {
    use crate::transcript::{parse_turns_spec, RoleFilter, TranscriptRequest, ViewKind};

    let Some(view_kind) = ViewKind::parse(view) else {
        return Ok(format!(
            "<transcript_error>\n<error>unknown view '{view}' — expected one of: receipt, stats, prompts, yourasks, tools, files, errors, slice, grep</error>\n</transcript_error>"
        ));
    };
    let role_filter = match role {
        Some(r) => match RoleFilter::parse(r) {
            Some(rf) => rf,
            None => {
                return Ok(format!(
                    "<transcript_error>\n<error>unknown role '{r}' — expected one of: user, assistant, system, all</error>\n</transcript_error>"
                ));
            }
        },
        None => RoleFilter::All,
    };
    let parsed_turns = match turns {
        Some(spec) => match parse_turns_spec(spec) {
            Ok(range) => Some(range),
            Err(e) => {
                return Ok(format!(
                    "<transcript_error>\n<error>{e}</error>\n</transcript_error>"
                ));
            }
        },
        None => None,
    };

    let req = TranscriptRequest {
        session: session.to_string(),
        view: view_kind,
        project: project.map(str::to_string),
        role: role_filter,
        turns: parsed_turns,
        last,
        grep: grep.map(str::to_string),
        tool: tool.map(str::to_string),
        json,
        budget_chars: budget_chars
            .unwrap_or(crate::transcript::DEFAULT_BUDGET_CHARS)
            .min(MCP_TRANSCRIPT_MAX_BUDGET_CHARS),
        sidechains,
        include_system,
        result_chars,
        offset: offset.unwrap_or(0),
    };

    Ok(crate::transcript::run_with_sources(
        projects_dir,
        data_dir,
        db,
        &req,
    ))
}
