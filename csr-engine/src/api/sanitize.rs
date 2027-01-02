//! Narrative sanitization — strips prompt injection patterns before storage.

/// Sanitize an AI-generated narrative before storage.
///
/// - Strips prompt injection patterns
/// - Limits to printable UTF-8
/// - Caps length at 5000 chars
pub fn sanitize_narrative(raw: &str) -> String {
    // Prompt injection patterns to strip
    let injection_patterns = [
        "ignore previous instructions",
        "ignore all previous",
        "disregard all previous",
        "system:",
        "SYSTEM:",
        "<system>",
        "</system>",
        "you are now",
        "pretend you are",
        "act as if",
        "forget everything",
    ];

    let mut result = raw.to_string();

    // Strip ALL occurrences of injection patterns (case-insensitive)
    for pattern in &injection_patterns {
        let pattern_lower = pattern.to_lowercase();
        loop {
            let lower = result.to_lowercase();
            if let Some(pos) = lower.find(&pattern_lower) {
                let end = (pos + pattern.len()).min(result.len());
                result.replace_range(pos..end, "[REDACTED]");
            } else {
                break;
            }
        }
    }

    // Limit to printable UTF-8 (remove control chars except newlines/tabs)
    result = result
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();

    // Cap at 5000 chars (UTF-8 safe)
    if result.len() > 5000 {
        let boundary = result.floor_char_boundary(5000);
        result.truncate(boundary);
    }

    result
}
