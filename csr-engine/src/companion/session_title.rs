//! The names of one session for the new panel's title bar: the conversation's title, which its
//! host shows in the terminal's tab and in its own lists, and the dreamer's name of the work, a
//! guess that changes. The bar needs both: `work_name::display` gives one or the other.
use crate::bridge::team::TeamMember;

/// The conversation's title: what a person named it, else its host's own title for it. A session
/// that has neither goes by its host's short name (`csr-engine-50`). Empty when it has no name but
/// a guess or an id.
pub(super) fn title(m: &TeamMember) -> &str {
    let own = m.claude_handle.as_ref().and_then(|h| h.title.as_deref());
    own.unwrap_or(match m.name_source.as_str() {
        "dream" | "fallback" | "" => "",
        _ => &m.name,
    })
}

/// The name of the work, where it says something `title` does not. Without any title it is what
/// the session is called, down to `claude-1a2b`.
pub(super) fn work<'a>(m: &'a TeamMember, title: &str) -> &'a str {
    let shown = m.shown.as_ref();
    let held = shown.map_or("", |s| s.work.as_str());
    let name = match (held, title) {
        ("", "") => shown.map_or(m.name.as_str(), |s| s.name.as_str()),
        _ => held,
    };
    let words = |t: &str| {
        let all: Vec<String> = t.split_whitespace().map(str::to_lowercase).collect();
        all
    };
    if words(name) == words(title) {
        ""
    } else {
        name
    }
}

/// What reaches this session in its Bridge room, and the tool that takes it.
pub(super) fn address(m: &TeamMember) -> String {
    let (address, tool) = m.address();
    match tool.split_whitespace().next() {
        Some(tool) if !address.is_empty() => format!("{address} ({tool})"),
        _ => String::new(),
    }
}

/// What the copy icon puts on the clipboard: the title, the full session id, and the Bridge
/// address of a session that has one, a line each.
pub(super) fn to_paste(title: &str, work: &str, id: &str, address: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    let name = if title.is_empty() { work } else { title };
    let mut lines = vec![name.to_owned(), id.to_owned()];
    if !address.is_empty() {
        lines.push(format!("Bridge address: {address}"));
    }
    lines.retain(|l| !l.is_empty());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companion::work_name::Shown;

    fn member(name: &str, source: &str, work: &str) -> TeamMember {
        TeamMember {
            name: name.into(),
            name_source: source.into(),
            session: "0199-full-id".into(),
            shown: Some(Shown {
                name: name.into(),
                work: work.into(),
                ..Shown::default()
            }),
            ..TeamMember::default()
        }
    }

    #[test]
    fn a_title_is_never_a_guess_or_an_id() {
        for (name, source, held, said, under) in [
            ("Harbour", "thread_name", "Map work", "Harbour", "Map work"),
            ("The harbour", "title", "the  Harbour", "The harbour", ""),
            ("Harbour", "rename", "", "Harbour", ""),
            ("harbour-50", "registry", "Tides", "harbour-50", "Tides"),
            ("Map work", "dream", "Map work", "", "Map work"),
            ("codex-9f3c", "fallback", "", "", "codex-9f3c"),
        ] {
            let m = member(name, source, held);
            assert_eq!((title(&m), work(&m, title(&m))), (said, under), "{source}");
        }
    }

    #[test]
    fn the_address_says_which_tool_takes_it() {
        let mut m = member("Tidy the harbour map", "registry", "");
        m.provider = "claude".into();
        assert_eq!(address(&m), "0199-full-id (csr_bridge_publish)");
        m.send_name = Some("harbour-50".into());
        assert_eq!(address(&m), "harbour-50 (SendMessage)");
        let all = to_paste("Tidy the harbour map", "", &m.session, &address(&m));
        assert_eq!(
            all,
            "Tidy the harbour map\n0199-full-id\nBridge address: harbour-50 (SendMessage)"
        );
        assert_eq!(to_paste("", "Map work", "0199", ""), "Map work\n0199");
        assert_eq!(to_paste("Tidy", "", "", ""), "");
    }
}
