//! A long, copied user turn in a transcript with no substantive assistant reply.
//! Used only to demote a result, never to remove it from retrieval.

/// Match a verbatim long query in a user turn, including a chunk that starts
/// partway through that turn. Abstain if the transcript carries any substantive
/// assistant turn, or if there is no structural evidence of a transcript.
pub(super) fn transcript_question_copy(content: &str, query: &str) -> bool {
    // Keyword-only candidates carry a display prefix before their raw text.
    // Interpret their transcript exactly as the semantic copy, without changing
    // the evidence text or accepting arbitrary bracketed wrappers.
    let content = content.strip_prefix("[keyword] ").unwrap_or(content);
    if !content.contains("user:") {
        return false;
    }
    let query = turn_words(query);
    if query.len() < 32 {
        return false;
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Role {
        Prefix,
        User,
        Assistant,
    }

    let mut turns = Vec::new();
    let mut role = Role::Prefix;
    let mut text = String::new();
    let mut saw_user = false;
    for line in content.lines() {
        let line = line.trim();
        // Examples and code snippets can contain literal transcript labels.
        if line.starts_with("```") || line.starts_with("~~~") || line.starts_with('>') {
            return false;
        }
        let marker = if let Some(body) = line.strip_prefix("user:") {
            saw_user = true;
            Some((Role::User, body))
        } else if let Some(body) = line.strip_prefix("assistant:") {
            Some((Role::Assistant, body))
        } else if retained_source_boundary(line) {
            Some((Role::Prefix, ""))
        } else {
            None
        };
        if let Some((next, body)) = marker {
            turns.push((role, std::mem::take(&mut text)));
            role = next;
            text.push_str(body.trim());
        } else {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(line);
        }
    }
    turns.push((role, text));
    if !saw_user {
        return false;
    }

    let mut copied = false;
    for (index, (role, body)) in turns.iter().enumerate() {
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        match role {
            Role::User => {
                copied |= !body.starts_with(['"', '\'', '`'])
                    && copies_query_suffix(&turn_words(body), &query, false);
            }
            Role::Prefix if index == 0 => {
                copied |= !body.starts_with(['"', '\'', '`'])
                    && copies_query_suffix(&turn_words(body), &query, true);
            }
            // A source-order separator is structural, not a license to hide
            // prose after it.
            Role::Prefix => return false,
            Role::Assistant => {
                if !assistant_plan(body)
                    && !(index + 1 == turns.len() && clipped_assistant_opener(body))
                {
                    return false;
                }
            }
        }
    }
    copied
}

fn turn_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn copies_query_suffix(candidate: &[String], query: &[String], clipped: bool) -> bool {
    // Require a long contiguous match. Shared vocabulary or repeated terms
    // alone cannot qualify. Unlabelled chunks may lose up to 30% of the query
    // at their leading boundary; explicit user turns must match in full.
    if candidate.len() < 28
        || candidate.len() > query.len()
        || candidate.len() * 10 < query.len() * 7
    {
        return false;
    }
    let start = query.len() - candidate.len();
    if !clipped {
        return start == 0 && candidate == query;
    }
    candidate == &query[start..]
        || (!candidate[0].is_empty()
            && candidate[0] != query[start]
            && query[start].ends_with(candidate[0].as_str())
            && candidate[1..] == query[start + 1..])
}

fn retained_source_boundary(line: &str) -> bool {
    let Some((index, rest)) = line.strip_prefix('[').and_then(|s| s.split_once(']')) else {
        return false;
    };
    let Some(order) = rest.trim().strip_prefix("Retained source order:") else {
        return false;
    };
    !index.is_empty()
        && index.bytes().all(|b| b.is_ascii_digit())
        && !order.trim().is_empty()
        && order.trim().bytes().all(|b| b.is_ascii_digit())
}

fn assistant_plan(body: &str) -> bool {
    // Every sentence must independently be a future-intent announcement.
    // A statement reporting a result makes the whole row abstain.
    if body.chars().count() > 520 || body.contains('\n') {
        return false;
    }
    let lower = body.to_lowercase().replace('’', "'");
    let mut sentences = lower
        .split(['.', '!', '…'])
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(first) = sentences.next() else {
        return false;
    };
    assistant_plan_sentence(first) && sentences.all(assistant_plan_sentence)
}

fn assistant_plan_sentence(sentence: &str) -> bool {
    if sentence.chars().count() > 260 {
        return false;
    }
    let Some(rest) = ["i'll ", "i will ", "let me "]
        .iter()
        .find_map(|prefix| sentence.strip_prefix(*prefix))
    else {
        return false;
    };
    let mut words = rest.split_whitespace();
    let Some(verb) = words.next() else {
        return false;
    };
    if !matches!(
        verb,
        "check"
            | "search"
            | "look"
            | "inspect"
            | "read"
            | "trace"
            | "review"
            | "investigate"
            | "verify"
            | "consult"
            | "find"
            | "compare"
            | "examine"
            | "distinguish"
    ) {
        return false;
    }
    !rest.contains([';', ':', '`', '=', '?'])
        && !rest.chars().any(|c| c.is_numeric())
        && ![
            " found ",
            " confirmed ",
            " showed ",
            " shows ",
            " results ",
            " already ",
        ]
        .iter()
        .any(|word| rest.contains(*word))
}

fn clipped_assistant_opener(body: &str) -> bool {
    // A chunk can end just as the next response begins. Accept only a
    // two-word article plus a tiny alphabetic fragment with no punctuation.
    let mut words = body.split_whitespace();
    matches!(words.next(), Some("The" | "A" | "An" | "the" | "a" | "an"))
        && words.next().is_some_and(|fragment| {
            (1..=2).contains(&fragment.chars().count()) && fragment.chars().all(char::is_alphabetic)
        })
        && words.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUERY: &str = "Could you explain in careful detail how the previous investigation checked the original input and identified the actual cause of the unexpected failure before we changed the configuration and wrote the new verification checks that established the correct behavior across the remaining supported scenarios and documented the reasons behind the eventual decision?";

    #[test]
    fn transcript_user_copy_and_future_plan_are_demoted() {
        assert!(transcript_question_copy(
            &format!("an earlier line\nuser: Can you look?\nuser: {QUERY}\nassistant: I’ll search the available evidence and trace what happened ...\nuser: What next?\nassistant: The fi"),
            QUERY,
        ));
        assert!(transcript_question_copy(
            &format!("user: Before that?\nuser: Earlier question?\nuser: {QUERY}\nuser: Another question?\nuser: More?"),
            QUERY,
        ));
    }

    #[test]
    fn each_sentence_of_a_multi_sentence_plan_must_be_future_intent() {
        assert!(transcript_question_copy(
            &format!("user: {QUERY}\nassistant: I’ll search the available material and trace it to the original transcript. I’ll distinguish the recommendation from other options, then compare the tradeoffs.\nuser: What next?"),
            QUERY,
        ));
        assert!(!transcript_question_copy(
            &format!("user: {QUERY}\nassistant: I’ll search the original material. I’ll compare the options. The missing configuration caused the failure."),
            QUERY,
        ));
        assert!(!transcript_question_copy(
            &format!("user: {QUERY}\nassistant: I’ll check the evidence. The answer is complete. I’ll compare the alternatives."),
            QUERY,
        ));
    }

    #[test]
    fn clipped_user_turn_requires_an_actual_transcript_boundary() {
        let suffix = QUERY
            .split_whitespace()
            .skip(7)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(transcript_question_copy(
            &format!("{suffix}\n[20] Retained source order: 188\nuser: more"),
            QUERY,
        ));
        let partial = suffix.get(2..).unwrap();
        assert!(transcript_question_copy(
            &format!("{partial}\nuser: What was next?"),
            QUERY,
        ));
        assert!(!transcript_question_copy(&suffix, QUERY));
    }

    #[test]
    fn keyword_display_prefix_matches_raw_transcript_without_hiding_evidence() {
        let labelled = format!("user: {QUERY}\nassistant: I’ll check the evidence.");
        assert!(transcript_question_copy(&labelled, QUERY));
        assert!(transcript_question_copy(
            &format!("[keyword] {labelled}"),
            QUERY
        ));
        let suffix = QUERY
            .split_whitespace()
            .skip(7)
            .collect::<Vec<_>>()
            .join(" ");
        let clipped = format!(
            "{}\n[20] Retained source order: 188\nuser: More?",
            &suffix[2..]
        );
        assert!(transcript_question_copy(&clipped, QUERY));
        assert!(transcript_question_copy(
            &format!("[keyword] {clipped}"),
            QUERY
        ));
        assert!(!transcript_question_copy(
            &format!("[keyword] user: {QUERY}\nassistant: The cause was a missing setting."),
            QUERY,
        ));
        assert!(!transcript_question_copy(
            &format!("[keyword] > user: {QUERY}\nuser: More?"),
            QUERY,
        ));
        assert!(!transcript_question_copy(
            &format!("[unrecognized] user: {QUERY}\nassistant: I’ll check."),
            QUERY,
        ));
    }

    #[test]
    fn preserves_real_assistant_responses_and_prose() {
        for answer in [
            "The cause was the missing configuration.",
            "The fix",
            "I’ll check again. The failure was already isolated.",
            "I'll look at the input; the repair is complete",
            "I'll check the evidence because the output shows a missing file.",
        ] {
            assert!(!transcript_question_copy(
                &format!("user: {QUERY}\nassistant: {answer}"),
                QUERY,
            ));
        }
        assert!(!transcript_question_copy(
            &format!("The document quoted: {QUERY}"),
            QUERY
        ));
        assert!(!transcript_question_copy(
            &format!("user: \"{QUERY}\"\nassistant: I’ll check"),
            QUERY,
        ));
        assert!(!transcript_question_copy(
            &format!("```text\nuser: {QUERY}\nassistant: I'll check\n```"),
            QUERY
        ));
        assert!(!transcript_question_copy(
            &format!("> user: {QUERY}\nuser: More?"),
            QUERY
        ));
        assert!(!transcript_question_copy(
            "user: correct behavior\nassistant: I'll check",
            "correct behavior"
        ));
        assert!(!transcript_question_copy(
            &format!(
                "user: {}\nassistant: I'll check",
                QUERY.replace("configuration", "database")
            ),
            QUERY,
        ));
    }
}
