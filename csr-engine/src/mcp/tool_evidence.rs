//! A scored assistant passage can represent a tool-heavy conversation.
//! Never manufacture a score or infer an author from formatted text.

fn git_record(body: &str) -> bool {
    let mut paths = 0;
    for line in body.lines() {
        let line = line.trim_start();
        let mut fields = line.split_whitespace();
        let Some(first) = fields.next() else { continue };
        let hash =
            |s: &str| (7..=40).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_hexdigit());
        if line.starts_with("diff --git ")
            || (hash(first) && fields.next().is_some())
            || (first == "commit" && fields.next().is_some_and(hash))
            || (first.starts_with('[')
                && line
                    .split_once(']')
                    .is_some_and(|(head, _)| head.split_whitespace().last().is_some_and(hash)))
        {
            return true;
        }
        if first.len() <= 2
            && first.bytes().all(|c| b"MADRCU?!".contains(&c))
            && fields.next().is_some()
        {
            paths += 1;
            if paths == 2 {
                return true;
            }
        }
    }
    false
}

pub(super) fn preserve(query: &str, body: &str) -> bool {
    let query = query.to_lowercase();
    if query.split(|c: char| !c.is_alphanumeric()).any(|s| {
        matches!(
            s,
            "stdout"
                | "stderr"
                | "traceback"
                | "diff"
                | "commit"
                | "sha"
                | "stacktrace"
                | "logs"
                | "log"
                | "verbatim"
        )
    }) || git_record(body)
    {
        return true;
    }
    // Protect an original quote even when no exact-hint field was supplied.
    let text = body.to_lowercase();
    let terms = |c: char| !c.is_alphanumeric();
    let words: Vec<_> = query.split(terms).filter(|s| !s.is_empty()).collect();
    let tokens: Vec<_> = text.split(terms).filter(|s| !s.is_empty()).collect();
    if words.len() < 2 {
        return true;
    }
    let pairs: std::collections::HashSet<_> = tokens.windows(2).collect();
    5 * words.windows(2).filter(|w| pairs.contains(*w)).count() >= 2 * (words.len() - 1)
}

/// The caller supplies eligible, same-session alternatives only. Enforce the
/// original conversation as well, since forks may share a session key.
pub(super) fn choose<'a>(
    original: Option<f32>,
    conversation: &str,
    content: impl Iterator<Item = (&'a str, &'a str, Option<f32>)>,
    margin: f32,
) -> Option<(&'a str, f32)> {
    let baseline = original.filter(|s| s.is_finite())?;
    if conversation.is_empty() {
        return None;
    }
    content
        .filter_map(|(id, c, s)| {
            let score = s?;
            (c == conversation && score.is_finite() && score + margin >= baseline)
                .then_some((id, score))
        })
        .reduce(|a, b| if b.1 > a.1 { b } else { a })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_git_and_literal_evidence() {
        for text in [
            "M  a.rs\n A b.rs",
            "commit 1234567",
            "diff --git a b",
            "[main a1b2c3d] update",
            "The old route disappeared.",
        ] {
            assert!(preserve("old route disappeared", text));
        }
        assert!(preserve("which logs failed", "arbitrary build output"));
        assert!(!preserve(
            "what strategy worked best",
            "build.rs:15   fn main()"
        ));
    }
    #[test]
    fn only_scores_from_original_conversation_can_win() {
        let options = [
            ("fork", "child", Some(9.0)),
            ("unknown", "x", None),
            ("nan", "x", Some(f32::NAN)),
            ("weak", "x", Some(0.74)),
            ("yes", "x", Some(0.75)),
            ("tie", "x", Some(0.75)),
        ];
        assert_eq!(
            choose(Some(1.0), "x", options.into_iter(), 0.25),
            Some(("yes", 0.75))
        );
        assert!(choose(Some(1.0), "x", options[..4].iter().copied(), 0.25).is_none());
        assert!(choose(None, "x", options.into_iter(), 0.25).is_none());
    }
}
