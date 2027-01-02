//! V3-to-Story synthesis — generate 2-3 sentence stories from existing extraction data.
//!
//! Tier 1: V3 search_index → extract User Request + Solution Pattern → story (free, ~2ms)
//! Tier 2: Heuristic enrichment → template story (free, ~1ms)
//! Tier 3: Haiku escalation (only when Tier 1+2 insufficient, $0.004)

/// Synthesize a story from V3 extraction content.
/// Extracts `## User Request` and `## Solution Pattern` sections.
/// Returns None if content is empty or unparseable.
pub fn synthesize_story_from_v3(v3_content: &str, project: &str) -> Option<String> {
    if v3_content.trim().is_empty() {
        return None;
    }

    let user_request = extract_section(v3_content, "## User Request");
    let solution = extract_section(v3_content, "## Solution Pattern");
    let code_ctx = extract_section(v3_content, "## Code Context");

    // Build story from available sections
    let mut parts = Vec::new();

    // A pasted request (a router status page, a log, a JSON body) is not what the session was
    // about: the story never quotes it, and neither does the fallback below.
    let pasted = |text: &str| crate::companion::paste::is_paste(text);
    if let Some(req) = user_request {
        let cleaned = clean_request_text(&req);
        if !cleaned.is_empty() && !pasted(&cleaned) {
            parts.push(cleaned);
        }
    }

    if let Some(sol) = solution {
        let files = extract_files_from_solution(&sol);
        if !files.is_empty() {
            let file_list: String = files.into_iter().take(3).collect::<Vec<_>>().join(", ");
            parts.push(format!("Modified {}", file_list));
        }
    }

    if let Some(ctx) = code_ctx {
        if let Some(lang) = ctx.lines().find(|l| l.starts_with("LANGUAGES:")) {
            parts.push(lang.trim().to_string());
        }
    }

    // Extract outcome from Signature section (after ---)
    // Actual completion_status values: "success", "failed", "partial" (from signature.rs)
    if let Some(sig_section) = extract_after_separator(v3_content, "---") {
        if sig_section.contains("\"success\"") || sig_section.contains("\"complete\"") {
            parts.push("Completed successfully".into());
        } else if sig_section.contains("\"partial\"") {
            parts.push("Partially completed".into());
        } else if sig_section.contains("\"failed\"") {
            parts.push("Failed — may need retry".into());
        }
        if sig_section.contains("\"error_recovery\":true") {
            parts.push("Resolved errors during session".into());
        }
    }

    // Extract active issues (unresolved)
    if let Some(issues) = extract_section(v3_content, "## Active Issues") {
        let issue_preview: String = issues.chars().take(100).collect();
        if issue_preview.len() > 20 {
            parts.push(format!("Unresolved: {}", issue_preview));
        }
    }

    if parts.is_empty() {
        // Fallback: try to extract anything meaningful from the raw content
        let first_line = v3_content
            .lines()
            .find(|l| !l.trim().is_empty() && !l.starts_with('#') && !pasted(l));
        if let Some(line) = first_line {
            let cleaned: String = line.trim().chars().take(200).collect();
            if cleaned.len() >= 10 {
                parts.push(format!("Session in {} project: {}", project, cleaned));
            }
        }
    }

    if parts.is_empty() {
        return None;
    }

    // Join and cap at 500 chars
    // ". " between parts, or a space after a part that already ends a sentence ("lately?").
    let story = parts.iter().fold(String::new(), |mut story, part| {
        if !story.is_empty() {
            story.push_str(if story.ends_with(['.', '?', '!']) {
                " "
            } else {
                ". "
            });
        }
        story.push_str(part);
        story
    });
    let capped: String = story.chars().take(500).collect();
    Some(capped)
}

/// The request a V3 extraction holds (its `## User Request` section, cleaned as the story
/// cleans it), or None when there is none or it was a paste. Never the signature block.
pub fn request_of(v3_content: &str) -> Option<String> {
    let request = clean_request_text(&extract_section(v3_content, "## User Request")?);
    (!request.is_empty() && !crate::companion::paste::is_paste(&request)).then_some(request)
}

/// Synthesize a story from heuristic enrichment data.
pub fn synthesize_story_from_heuristic(heuristic: &str, project: &str) -> String {
    let tools = extract_heuristic_field(heuristic, "Tools:");
    let msgs = extract_heuristic_field(heuristic, "Messages:");
    let has_errors = heuristic.contains("Had errors: yes");

    let mut story = format!("Session in {} project", project);
    if let Some(tools_str) = tools {
        story.push_str(&format!(" using {}", tools_str));
    }
    if let Some(msgs_str) = msgs {
        story.push_str(&format!(" ({} messages)", msgs_str));
    }
    if has_errors {
        story.push_str(" with error investigation");
    }
    story.push('.');
    story
}

/// Determine if a conversation needs LLM narrative (Haiku) vs template.
pub fn needs_haiku(v3_content: Option<&str>, heuristic: Option<&str>, msg_count: usize) -> bool {
    match (v3_content, heuristic) {
        (None, None) => msg_count >= 5,
        (Some(v3), _) => {
            let req = extract_section(v3, "## User Request");
            req.map(|r| r.len() < 30).unwrap_or(true) && msg_count >= 30
        }
        (None, Some(_)) => msg_count >= 50,
    }
}

// --- Helpers ---

fn extract_section(content: &str, header: &str) -> Option<String> {
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.iter().position(|l| l.starts_with(header))?;
    let mut result = String::new();
    for line in &lines[start + 1..] {
        // `---` opens the extraction's signature block (`Signature: {json}`), never a section's
        // words: a story that read through it showed the raw JSON in the pane.
        if line.starts_with("## ") || line.trim() == "---" {
            break;
        }
        if !line.trim().is_empty() {
            if !result.is_empty() {
                result.push(' ');
            }
            result.push_str(line.trim());
        }
    }
    if result.is_empty() {
        None
    } else {
        Some(result)
    }
}

fn clean_request_text(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .replace("\\n", " ")
        .replace("\\\"", "\"")
        .chars()
        .take(200)
        .collect::<String>()
        .trim()
        .to_string()
}

fn extract_files_from_solution(solution: &str) -> Vec<String> {
    // extract_section joins lines with spaces, so "modification: src/auth.rs" is intact
    // but multi-line sections become one string. Find "TYPE: PATH" patterns.
    let mut files = Vec::new();
    for prefix in &["creation: ", "modification: "] {
        let mut search_from = 0;
        while let Some(pos) = solution[search_from..].find(prefix) {
            let start = search_from + pos + prefix.len();
            // Take the next whitespace-delimited token as the file path
            let rest = &solution[start..];
            let file: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
            if !file.is_empty() {
                files.push(file);
            }
            search_from = start;
        }
    }
    files
}

fn extract_after_separator(content: &str, sep: &str) -> Option<String> {
    let pos = content.find(sep)?;
    Some(content[pos + sep.len()..].to_string())
}

fn extract_heuristic_field<'a>(heuristic: &'a str, field: &str) -> Option<&'a str> {
    heuristic.find(field).map(|pos| {
        let start = pos + field.len();
        let rest = &heuristic[start..];
        rest.split('\n').next().unwrap_or("").trim()
    })
}
