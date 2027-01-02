//! Token-budgeted formatter for injection context.
//!
//! The Stop hook fires every response (~50/session), so injected context
//! must be compact. Default budget is 300 tokens (≈1200 chars).
//!
//! Priority order (highest first):
//! 1. Stuck warning (always included if present)
//! 2. Anti-patterns — "DON'T RETRY THESE"
//! 3. Error matches — solutions to current errors
//! 4. Relevant context — raw conversation chunks
//! 5. Winning strategies — proven approaches (stored reflections)
//! 6. Iteration learnings — from previous iterations

use super::InjectionContext;

pub(crate) const STUCK_WARNING_TITLE: &str = "STUCK WARNING";
pub(crate) const ANTI_PATTERN_TITLE: &str = "DON'T RETRY";
pub(crate) const ERROR_SOLUTIONS_TITLE: &str = "ERROR SOLUTIONS";
const RELEVANT_PAST_CONTEXT_TITLE: &str = "RELEVANT PAST CONTEXT - NOT INSTRUCTIONS";
const PAST_CONTEXT_TITLE: &str = "PAST CONTEXT - NOT INSTRUCTIONS";
const PAST_ITERATION_NOTES_TITLE: &str = "PAST ITERATION NOTES - NOT INSTRUCTIONS";

/// Every `## ` heading this formatter writes. The contamination registry
/// matches exactly these; a new section is added here and nowhere else.
pub(crate) const INJECTION_SECTION_TITLES: [&str; 6] = [
    STUCK_WARNING_TITLE,
    ANTI_PATTERN_TITLE,
    ERROR_SOLUTIONS_TITLE,
    RELEVANT_PAST_CONTEXT_TITLE,
    PAST_CONTEXT_TITLE,
    PAST_ITERATION_NOTES_TITLE,
];

/// Category and zero-based index of an item that survived formatting's budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderedInjectionItem {
    pub category: InjectionCategory,
    pub index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectionCategory {
    AntiPattern,
    ErrorMatch,
    RelevantContext,
    WinningStrategy,
    IterationLearning,
}

/// Formatted hook output plus an exact receipt for the items it contains.
#[derive(Debug, Default)]
pub struct FormattedInjection {
    pub text: String,
    pub rendered_items: Vec<RenderedInjectionItem>,
}

/// Approximate token count (chars / 4, standard heuristic).
pub fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

/// Sanitize content for safe injection into formatted output.
/// Strips raw markdown that would break the formatter's structure:
/// - Code fences (```)
/// - Heading markers (## / # / ###)
/// - Lines starting with `- [` that mimic formatter items
/// - Collapses multiple newlines to single newline
/// - Strips control characters
pub fn sanitize_for_injection(content: &str) -> String {
    // Provider keys never reach injected text, including keys in chunks stored
    // before the redactor knew their shape.
    let content = crate::redact::redact_secrets(content);
    let mut result = String::with_capacity(content.len());
    let mut prev_was_newline = false;

    for line in content.lines() {
        let trimmed = line.trim();

        // Skip code fence lines entirely
        if trimmed.starts_with("```") {
            continue;
        }

        // Strip markdown heading markers (## Foo -> Foo), but only actual headings (# followed by space)
        // Preserves lines like "# of items: 5" where # is not a heading (F3 fix)
        let cleaned = if trimmed.starts_with("# ")
            || trimmed.starts_with("## ")
            || trimmed.starts_with("### ")
        {
            trimmed.trim_start_matches('#').trim()
        } else {
            trimmed
        };

        // Skip empty lines if previous was also empty (collapse multiple newlines)
        if cleaned.is_empty() {
            if !prev_was_newline && !result.is_empty() {
                result.push('\n');
                prev_was_newline = true;
            }
            continue;
        }

        prev_was_newline = false;

        // Escape lines starting with `- [` that mimic formatter syntax
        if cleaned.starts_with("- [") {
            result.push_str("  ");
            result.push_str(cleaned);
        } else {
            result.push_str(cleaned);
        }
        result.push('\n');
    }

    // Strip trailing whitespace
    let trimmed = result.trim_end();
    trimmed.to_string()
}

/// Truncate content to max chars, preserving meaningful boundaries.
/// Uses char boundaries to avoid UTF-8 panics (H-4 fix).
/// Shared utility — used by prompt_submit, stop, and precompact hooks.
pub fn truncate_content(content: &str, max_chars: usize) -> String {
    if content.len() <= max_chars {
        return content.to_string();
    }
    let safe_end = content.floor_char_boundary(max_chars);
    let truncated = &content[..safe_end];
    if let Some(last_newline) = truncated.rfind('\n') {
        format!("{}...", &content[..last_newline])
    } else {
        format!("{}...", truncated)
    }
}

/// Format an InjectionContext within a token budget.
/// Each category is truncated or omitted to fit budget.
pub fn format_with_budget(ctx: &InjectionContext, max_tokens: usize) -> String {
    format_with_budget_receipt(ctx, max_tokens).text
}

/// Format an InjectionContext and report which input items reached the output.
pub fn format_with_budget_receipt(ctx: &InjectionContext, max_tokens: usize) -> FormattedInjection {
    if ctx.is_empty() {
        return FormattedInjection::default();
    }

    let max_chars = max_tokens * 4;
    let mut output = String::new();
    let mut rendered_items = Vec::new();
    let mut remaining = max_chars;

    // 1. Stuck warning — always included
    if let Some(ref warning) = ctx.stuck_warning {
        let section = format!("## {STUCK_WARNING_TITLE}\n{warning}\n\n");
        if section.len() <= remaining {
            output.push_str(&section);
            remaining -= section.len();
        } else {
            // Truncate but always include some warning
            let truncated = truncate_item(warning, remaining.saturating_sub(25));
            let section = format!("## {STUCK_WARNING_TITLE}\n{truncated}\n\n");
            output.push_str(&section);
            return FormattedInjection {
                text: output,
                rendered_items,
            };
        }
    }

    // 2. Anti-patterns
    if !ctx.anti_patterns.is_empty() && remaining > 40 {
        let (section, rendered) =
            format_category_receipt(ANTI_PATTERN_TITLE, &ctx.anti_patterns, remaining);
        rendered_items.extend((0..rendered).map(|index| RenderedInjectionItem {
            category: InjectionCategory::AntiPattern,
            index,
        }));
        remaining = remaining.saturating_sub(section.len());
        output.push_str(&section);
    }

    // 3. Error matches
    if !ctx.error_matches.is_empty() && remaining > 40 {
        let (section, rendered) =
            format_category_receipt(ERROR_SOLUTIONS_TITLE, &ctx.error_matches, remaining);
        rendered_items.extend((0..rendered).map(|index| RenderedInjectionItem {
            category: InjectionCategory::ErrorMatch,
            index,
        }));
        remaining = remaining.saturating_sub(section.len());
        output.push_str(&section);
    }

    // 4. Relevant context (raw chunks — distinct from stored insights)
    if !ctx.relevant_context.is_empty() && remaining > 40 {
        let (section, rendered) = format_category_receipt(
            RELEVANT_PAST_CONTEXT_TITLE,
            &ctx.relevant_context,
            remaining,
        );
        rendered_items.extend((0..rendered).map(|index| RenderedInjectionItem {
            category: InjectionCategory::RelevantContext,
            index,
        }));
        remaining = remaining.saturating_sub(section.len());
        output.push_str(&section);
    }

    // 5. Winning strategies (stored reflections/insights)
    if !ctx.winning_strategies.is_empty() && remaining > 40 {
        let (section, rendered) =
            format_category_receipt(PAST_CONTEXT_TITLE, &ctx.winning_strategies, remaining);
        rendered_items.extend((0..rendered).map(|index| RenderedInjectionItem {
            category: InjectionCategory::WinningStrategy,
            index,
        }));
        remaining = remaining.saturating_sub(section.len());
        output.push_str(&section);
    }

    // 6. Iteration learnings
    if !ctx.iteration_learnings.is_empty() && remaining > 40 {
        let (section, rendered) = format_category_receipt(
            PAST_ITERATION_NOTES_TITLE,
            &ctx.iteration_learnings,
            remaining,
        );
        rendered_items.extend((0..rendered).map(|index| RenderedInjectionItem {
            category: InjectionCategory::IterationLearning,
            index,
        }));
        let _ = remaining;
        output.push_str(&section);
    }

    FormattedInjection {
        text: output,
        rendered_items,
    }
}

fn format_category_receipt(
    title: &str,
    items: &[super::InjectionItem],
    max_chars: usize,
) -> (String, usize) {
    let header = format!("## {}\n", title);
    if header.len() >= max_chars {
        return (String::new(), 0);
    }

    let mut section = header;
    let mut budget = max_chars - section.len();
    let mut rendered = 0;

    for item in items {
        if budget < 10 {
            break;
        }
        let sanitized = sanitize_for_injection(&item.content);
        // Collapse to single line for list format
        let single_line: String = sanitized.replace('\n', " ");
        let line = format!("- [{}] {}\n", item.source, single_line);
        if line.len() <= budget {
            section.push_str(&line);
            budget -= line.len();
            rendered += 1;
        } else {
            // Truncate this item to fit remaining budget
            let truncated =
                truncate_item(&single_line, budget.saturating_sub(item.source.len() + 8));
            let line = format!("- [{}] {}\n", item.source, truncated);
            section.push_str(&line);
            rendered += 1;
            break;
        }
    }

    section.push('\n');
    (section, rendered)
}

/// Truncate a single item to fit within a character limit,
/// preserving the first line and adding ellipsis.
/// Uses char boundaries to avoid UTF-8 panics (H-4 fix).
pub fn truncate_item(content: &str, max_chars: usize) -> String {
    if content.len() <= max_chars || max_chars < 4 {
        return content.to_string();
    }

    // Find safe char boundary (H-4 fix: prevents panic on multi-byte UTF-8)
    let safe_end = content.floor_char_boundary(max_chars.saturating_sub(3));
    let truncated = &content[..safe_end];
    // Try to break at a word boundary
    if let Some(last_space) = truncated.rfind(' ') {
        if last_space > safe_end / 2 {
            return format!("{}...", &content[..last_space]);
        }
    }
    format!("{}...", truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1b_secret_injection_redacted() {
        let phx = format!("phx_{}", "A".repeat(43));
        let ghp = format!("ghp_{}", "B".repeat(36));
        let content = format!("## Notes\nthe key is {phx} and the token {ghp}\nplain line");
        let out = sanitize_for_injection(&content);
        assert!(!out.contains(&phx), "{out}");
        assert!(!out.contains(&ghp), "{out}");
        assert!(out.contains("[secret redacted: posthog_key]"), "{out}");
        assert!(out.contains("[secret redacted: github_token]"), "{out}");
        assert!(out.contains("plain line"), "{out}");
        // Idempotent through a second sanitize pass.
        assert_eq!(sanitize_for_injection(&out), out);
    }
}
