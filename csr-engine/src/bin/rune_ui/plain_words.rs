//! The engine's words as a page with named buttons says them. The old panel shows a letter on each
//! button and says "s types this"; here the button has a name, and the sentence says that name.
//! The old panel also writes addresses out (`bridge:b1_…`, whole session ids): a page shows what
//! they stand for. What Copy takes is not changed.

/// The button that puts words into the agent's prompt, wherever there is one.
pub(super) const SEND: &str = "Send to the agent";

/// The engine's words, without letters for buttons and without ids.
pub(super) fn said(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(|l| named(&buttons(l))).collect();
    lines.join("\n")
}

/// Only the engine's own sentences are changed, by how they begin: a person's words stay.
fn buttons(line: &str) -> String {
    if let Some(rest) = line.strip_prefix("Press c to copy ") {
        return format!("Copy {rest}");
    }
    if let Some(rest) = line.strip_prefix("s types this into ") {
        let rest = rest.replace("CSR's notes", "Self-Reflect's notes");
        return format!("“{SEND}” types this into {rest}");
    }
    if let Some(rest) = line.strip_prefix("Press s to type ") {
        return format!("“{SEND}” types {rest}");
    }
    line.replace(
        "* Estimate. c copies each row",
        "* Estimate. “Copy” takes each row",
    )
}

fn hex(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_hexdigit())
}
/// A whole session id: 8-4-4-4-12.
fn session(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let sizes: Vec<usize> = parts.iter().map(|p| p.len()).collect();
    sizes == [8, 4, 4, 4, 12] && parts.iter().all(|p| hex(p))
}
fn holds_session(text: &str) -> bool {
    (0..text.len()).any(|at| text.get(at..at + 36).is_some_and(session))
}
/// `r_6a3cd5…`, `b1_f83a…`: a letter or two, a digit at most, and a long number.
fn store_id(text: &str) -> Option<&str> {
    let (kind, number) = text.split_once('_')?;
    let kind_ok = matches!(kind, "r" | "b" | "b1" | "t" | "g" | "s" | "conv");
    (kind_ok && number.len() >= 6 && (hex(number) || holds_session(number))).then_some(kind)
}
/// What one word stands for, when it is an id.
fn stands_for(word: &str) -> Option<&'static str> {
    if let Some(id) = word.strip_prefix("bridge:") {
        return (!id.is_empty()).then_some("a note on the Bridge");
    }
    if let Some(id) = word.strip_prefix("dream:") {
        return (!id.is_empty()).then_some("a dream");
    }
    if let Some(id) = word.strip_prefix("owner:") {
        return holds_session(id).then_some("you");
    }
    match store_id(word) {
        Some("r") => return Some("this room"),
        Some("b" | "b1") => return Some("a note on the Bridge"),
        Some("conv") => return Some("its"),
        Some(_) => return Some("one record"),
        None => {}
    }
    if !holds_session(word) {
        return None;
    }
    Some(if word.contains('/') {
        "its own file"
    } else {
        "a session"
    })
}

/// The line with every id in it said as what it stands for.
fn named(line: &str) -> String {
    // Where a goal comes from is a line of its own.
    for (start, whole) in [
        ("Bridge item ", "A note on the Bridge"),
        ("Dreamer suggestion ", "A dream"),
        ("Worker practice (", "What workers do again and again"),
        ("practice:", "What workers do again and again"),
    ] {
        if line.starts_with(start) {
            return whole.into();
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut changed = false;
    for word in line.split(' ') {
        const EDGE: [char; 10] = ['(', ')', ',', '.', ';', '`', '"', '\'', '[', ']'];
        let bare = word.trim_matches(EDGE);
        let after = out.last().map(|w| w.to_lowercase()).unwrap_or_default();
        // "session 3002ab28": the short form of an id, which only this word gives away.
        let short = matches!(&*after, "session" | "conversation") && bare.len() >= 8 && hex(bare);
        let stands = match stands_for(bare) {
            Some(_) if after == "conversation:" => Some("on record"),
            Some(_) if after == "session" => Some(""),
            None if short => Some(""),
            other => other,
        };
        match stands {
            None => out.push(word.to_owned()),
            Some(name) => {
                changed = true;
                let mut new = word.replacen(bare, name, 1);
                if out.is_empty() {
                    new = super::capital(&new);
                }
                // Nothing is left of it but its comma: that belongs to the word before.
                match out.last_mut().filter(|_| name.is_empty()) {
                    Some(last) => last.push_str(&new),
                    None => out.push(new),
                }
            }
        }
    }
    if changed {
        out.join(" ")
    } else {
        line.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SID: &str = "3002ab28-7ba1-4c61-9d2e-0a1b2c3d4e5f";

    #[test]
    fn a_sentence_names_the_button_and_not_a_letter() {
        assert_eq!(
            said("Press c to copy the rule, then paste it into CLAUDE.md."),
            "Copy the rule, then paste it into CLAUDE.md."
        );
        assert_eq!(
            said("s types this into Codex, with CSR's notes on it."),
            "“Send to the agent” types this into Codex, with Self-Reflect's notes on it."
        );
        assert_eq!(
            said("Press s to type a recap message into Claude's prompt."),
            "“Send to the agent” types a recap message into Claude's prompt."
        );
        // A person's own words stay as they are.
        for own in ["He said: Press c to copy it", "the s types this into X", ""] {
            assert_eq!(said(own), own);
        }
    }

    #[test]
    fn an_id_is_said_as_what_it_stands_for() {
        for (line, want) in [
            ("bridge:b1_f83a06941e29d8d5", "A note on the Bridge"),
            ("Bridge item b1_f83a06941e29d8d5", "A note on the Bridge"),
            ("Dreamer suggestion 0f0f0f0a", "A dream"),
            ("dream:0f0f0f0a", "A dream"),
            ("Notes of r_6a3cd5aa01", "Notes of this room"),
            (&format!("id {SID}"), "id a session"),
            (
                &format!("Conversation: {SID} (project folder site)"),
                "Conversation: on record (project folder site)",
            ),
            (
                &format!("Transcript: /Users/x/.claude/projects/site/{SID}.jsonl (gone from disk)"),
                "Transcript: its own file (gone from disk)",
            ),
            (
                &format!("Database: /x/csr-engine.db (conv_{SID} chunks, episodes and summary)"),
                "Database: /x/csr-engine.db (its chunks, episodes and summary)",
            ),
            (
                "session 3002ab28, quiet when it ended",
                "session, quiet when it ended",
            ),
        ] {
            assert_eq!(said(line), want, "{line}");
        }
        for own in [
            "Commit 8e4e3f27",
            "A half-done, well-known 4-way-merge",
            "render/instrument.rs · draw",
            "The session decided on b_tree and r_value",
        ] {
            assert_eq!(said(own), own);
        }
    }
}
