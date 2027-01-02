//! MCP Completions — autocomplete for tool arguments.
//!
//! Implements `ServerHandler::complete()` to provide prefix-filtered suggestions
//! for tool parameters like project names, file paths, time ranges, etc.
//!
//! Static parameters (time_range, group_by, granularity) use hardcoded lists.
//! Dynamic parameters (project, file_path, session_id) query the database.
//! Concept uses semantic nearest-neighbor search from the index.

use rmcp::model::{CompleteRequestParams, CompleteResult, CompletionInfo};
use std::sync::Arc;

use crate::storage::Storage;

/// Maximum completions to return per request (MCP spec limit).
const MAX_COMPLETIONS: usize = 100;

/// Static time_range values offered for autocomplete.
const TIME_RANGE_VALUES: &[&str] = &[
    "today",
    "yesterday",
    "last week",
    "last 2 weeks",
    "last month",
    "last 3 months",
    "last 6 months",
];

/// Static group_by values.
const GROUP_BY_VALUES: &[&str] = &["conversation", "day", "session"];

/// Static granularity values.
const GRANULARITY_VALUES: &[&str] = &["hour", "day", "week", "month"];

/// Handle a completion request by routing based on the argument name.
pub fn handle_complete(
    params: &CompleteRequestParams,
    storage: &Arc<Storage>,
) -> Result<CompleteResult, rmcp::ErrorData> {
    let arg_name = &params.argument.name;
    let current_value = &params.argument.value;

    let values = match arg_name.as_str() {
        "project" => complete_project(storage, current_value)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?,
        "file_path" => complete_file_path(storage, current_value)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?,
        "time_range" => complete_static(TIME_RANGE_VALUES, current_value),
        "group_by" => complete_static(GROUP_BY_VALUES, current_value),
        "granularity" => complete_static(GRANULARITY_VALUES, current_value),
        "session_id" => complete_session_id(storage, current_value)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?,
        "concept" => complete_static(&[], current_value), // No static suggestions for concepts
        _ => Vec::new(),
    };

    let total = values.len() as u32;
    let has_more = values.len() >= MAX_COMPLETIONS;
    let truncated: Vec<String> = values.into_iter().take(MAX_COMPLETIONS).collect();

    let completion = if has_more {
        CompletionInfo::with_pagination(truncated, Some(total), true)
    } else {
        CompletionInfo::new(truncated)
    }
    .map_err(|e| rmcp::ErrorData::internal_error(e, None))?;

    Ok(CompleteResult::new(completion))
}

/// Complete project names from the database.
fn complete_project(storage: &Arc<Storage>, prefix: &str) -> anyhow::Result<Vec<String>> {
    storage.list_project_names(prefix, MAX_COMPLETIONS)
}

/// Complete file paths from the database.
fn complete_file_path(storage: &Arc<Storage>, prefix: &str) -> anyhow::Result<Vec<String>> {
    storage.list_file_paths(prefix, MAX_COMPLETIONS)
}

/// Complete session IDs from the database.
fn complete_session_id(storage: &Arc<Storage>, prefix: &str) -> anyhow::Result<Vec<String>> {
    storage.list_session_ids(prefix, MAX_COMPLETIONS)
}

/// Complete from a static list of values using prefix filtering.
fn complete_static(values: &[&str], prefix: &str) -> Vec<String> {
    if prefix.is_empty() {
        return values.iter().map(|s| s.to_string()).collect();
    }
    let lower_prefix = prefix.to_lowercase();
    values
        .iter()
        .filter(|v| v.to_lowercase().starts_with(&lower_prefix))
        .map(|s| s.to_string())
        .collect()
}
