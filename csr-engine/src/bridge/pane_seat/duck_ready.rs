//! Whether a session's own window can take a wake now. Read-only: it looks, it types nothing.
//!
//! [`super::wake_addressed`] checks the window again before it submits. A draft needs a separate
//! read: `herdr agent prompt` appends to what stands in the prompt and submits both (measured
//! with herdr 0.9.5, Claude Code 2.1.358 and Codex 0.180.0). So the prompt is read here, and only
//! one that is seen to be empty counts. A window the person's cursor is in never counts: nothing
//! can be typed between this look and the submission unless the cursor goes there first, and the
//! wake refuses that.
use super::*;

/// What stands between a dream and the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ready {
    Yes,
    /// A turn runs, or the window is still starting.
    Working,
    /// An approval or a question is up.
    Question,
    /// The person's cursor is in it.
    Focused,
    /// Words stand in its prompt.
    Draft,
    /// Its prompt could not be read.
    Unread,
    /// Not exactly one window of herdr reports this session.
    NoWindow,
}

/// How many rows of the screen's foot hold the prompt.
const FOOT: &str = "24";

/// Whether a herdr holds this session, or may: one that runs and does not answer counts as yes.
#[cfg(feature = "rune-native")]
pub(crate) fn may_hold(herdr: &dyn Herdr, session: &str, provider: Provider) -> bool {
    let deadline = Instant::now() + Duration::from_millis(400);
    all_herdr_sockets(herdr, None).into_iter().any(|socket| {
        match agent_list_before(herdr, &socket, deadline) {
            AgentListRead::Agents(agents) => {
                agents.iter().any(|a| native_agent(a, provider, session))
            }
            AgentListRead::ServerNotRunning => false,
            // A socket that a herdr left behind takes no connection.
            AgentListRead::Failed => std::os::unix::net::UnixStream::connect(&socket).is_ok(),
        }
    })
}

pub(super) fn require_empty(
    db: &BridgeStore,
    session: &str,
    provider: Provider,
    herdr: &dyn Herdr,
    socket: &Path,
    pane: &str,
    terminal: &str,
) -> Result<(), &'static str> {
    match ready(db, session, provider, herdr, Some((socket, pane, terminal))) {
        Ready::Yes => Ok(()),
        Ready::Draft => Err("target_has_draft"),
        Ready::Unread => Err("target_prompt_unread"),
        Ready::Focused => Err("target_focused"),
        Ready::Working | Ready::Question => Err("target_not_idle"),
        Ready::NoWindow => Err("no_verified_target"),
    }
}

pub(crate) fn ready(
    db: &BridgeStore,
    session: &str,
    provider: Provider,
    herdr: &dyn Herdr,
    expected: Option<(&Path, &str, &str)>,
) -> Ready {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut found: Vec<(PathBuf, Value)> = Vec::new();
    for socket in all_herdr_sockets(herdr, expected.map(|(socket, _, _)| socket)) {
        let agents = match agent_list_before(herdr, &socket, deadline) {
            AgentListRead::Agents(agents) => agents,
            AgentListRead::ServerNotRunning => continue,
            AgentListRead::Failed => return Ready::Unread,
        };
        let own = agents
            .into_iter()
            .filter(|a| native_agent(a, provider, session));
        found.extend(own.map(|agent| (socket.clone(), agent)));
    }
    let [(socket, agent)] = found.as_slice() else {
        return Ready::NoWindow;
    };
    if expected.is_some_and(|(sock, pane, terminal)| {
        socket != sock || agent["pane_id"] != pane || agent["terminal_id"] != terminal
    }) {
        return Ready::NoWindow;
    }
    if provider == Provider::Codex && !codex_pane_binding_disabled(herdr) {
        // The wake refuses a window that is not the one this session was bound to.
        if let Some(binding) = pane_binding::get(db, session).ok().flatten() {
            if &binding.socket != socket
                || bound_codex_agent_matches(agent, &binding, session).is_err()
            {
                return Ready::NoWindow;
            }
        }
    }
    match agent["agent_status"].as_str() {
        Some("idle" | "done") if agent["launch_pending"] != true => {}
        Some("blocked") => return Ready::Question,
        _ => return Ready::Working,
    }
    if agent["focused"] != false {
        return Ready::Focused;
    }
    let (Some(pane), Some(left)) = (agent["pane_id"].as_str(), remaining_budget(deadline)) else {
        return Ready::NoWindow;
    };
    let read = [
        "agent", "read", pane, "--source", "visible", "--lines", FOOT, "--ansi",
    ];
    match herdr.run_with_timeout(socket, &read, left) {
        Some(screen) => match prompt(&screen, provider) {
            Prompt::Empty => Ready::Yes,
            Prompt::Draft => Ready::Draft,
            Prompt::Unknown => Ready::Unread,
        },
        None => Ready::Unread,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prompt {
    Empty,
    Draft,
    Unknown,
}

#[derive(Clone, Copy, Default)]
struct Look {
    dim: bool,
    inverse: bool,
}

/// A row's characters, each with how it is drawn.
fn cells(row: &str, look: &mut Look) -> Vec<(char, Look)> {
    let mut out = Vec::new();
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push((c, *look));
            continue;
        }
        if chars.next_if_eq(&'[').is_none() {
            continue;
        }
        let mut code = String::new();
        let mut end = ' ';
        for c in chars.by_ref() {
            if ('@'..='~').contains(&c) {
                end = c;
                break;
            }
            code.push(c);
        }
        if end != 'm' {
            continue;
        }
        let mut codes = code.split(';');
        while let Some(code) = codes.next() {
            match code {
                "" | "0" => *look = Look::default(),
                "2" => look.dim = true,
                "22" => look.dim = false,
                "7" => look.inverse = true,
                "27" => look.inverse = false,
                // A colour's own numbers are no styles.
                "38" | "48" => match codes.next() {
                    Some("2") => drop(codes.nth(2)),
                    Some("5") => drop(codes.next()),
                    _ => {}
                },
                _ => {}
            }
        }
    }
    out
}

/// What the prompt holds: the rows between the screen's last two rules, the first of which starts
/// with the prompt's mark. A dialog, a menu or a layout this does not know has no such box.
pub(crate) fn prompt(screen: &str, provider: Provider) -> Prompt {
    let mut look = Look::default();
    let rows: Vec<Vec<(char, Look)>> = screen
        .lines()
        .map(|row| cells(row.trim_end_matches('\r'), &mut look))
        .collect();
    let rule = |row: &Vec<(char, Look)>| {
        let mut drawn = row.iter().map(|(c, _)| *c).filter(|c| !c.is_whitespace());
        let lines = row.iter().filter(|(c, _)| *c == '─').count();
        lines >= 10 && drawn.all(|c| c == '─')
    };
    let rules: Vec<usize> = (0..rows.len()).filter(|i| rule(&rows[*i])).collect();
    let [.., from, to] = rules.as_slice() else {
        return Prompt::Unknown;
    };
    let mut boxed = rows[from + 1..*to].iter();
    let Some(first) = boxed.next() else {
        return Prompt::Unknown;
    };
    let Some(mark) = first.iter().position(|(c, _)| !c.is_whitespace()) else {
        return Prompt::Unknown;
    };
    let agy_mark = provider == Provider::Agy && first[mark].0 == '>';
    if !agy_mark && !matches!(first[mark].0, '❯' | '›') {
        return Prompt::Unknown;
    }
    let words: Vec<(char, Look)> = first[mark + 1..]
        .iter()
        .chain(boxed.flatten())
        .copied()
        .filter(|(c, _)| !c.is_whitespace())
        .collect();
    // agy has a bare prompt, without a dim placeholder.
    if agy_mark {
        return if words.is_empty() {
            Prompt::Empty
        } else {
            Prompt::Draft
        };
    }
    // The hint in an empty prompt is dim; the cursor stands on its first letter.
    let hint = match words.as_slice() {
        [(_, first), rest @ ..] if first.inverse && !rest.is_empty() => rest,
        all => all,
    };
    if hint.iter().all(|(_, look)| look.dim) {
        Prompt::Empty
    } else {
        Prompt::Draft
    }
}

#[cfg(test)]
#[path = "duck_ready_tests.rs"]
mod tests;
