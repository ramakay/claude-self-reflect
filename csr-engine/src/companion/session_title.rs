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
