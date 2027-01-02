use super::{
    array,
    paths::{read_json, Paths},
    render::text::{control, fit, one_line},
    string,
};
use crate::process::CommandDeadline;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    process::Command,
};

#[path = "ask.rs"]
pub mod ask;
#[path = "dream_ask.rs"]
pub(super) mod dream_ask;

pub fn straight(text: &str) -> String {
    one_line(&text.replace(['“', '”'], "\""), usize::MAX)
}
pub fn closed_send(head: &str, body: &str, most: usize) -> String {
    let head = one_line(head, usize::MAX) + " ";
    let room = most.saturating_sub(head.chars().count() + 2).max(1);
    format!("{head}“{}”", fit(&straight(body), room))
}
pub(crate) fn dream_draft(d: &Value) -> String {
    closed_send(
        &format!(
            "Self-Reflect's dreamer asked this while you worked, quoted: “{}” Its reasoning:",
            straight(string(&d["line"]))
        ),
        &format!("{}. {}", string(&d["title"]), string(&d["text"])),
        crate::companion::app::dreamer::text::SEND_PANE_QUOTED,
    )
}

/// A press may fill only the verified, idle, empty prompt of its own session.
pub(super) fn dream_prompt_ready(
    paths: &Paths,
    agent: &str,
    sid: &str,
) -> Result<(), &'static str> {
    use crate::bridge::pane_seat::duck_ready::{prompt, Prompt};
    if !DRAFT_TO.with(|to| to.borrow().as_deref() == Some(agent)) {
        return Err("No agent window");
    }
    let provider = super::paths::vendor_session(sid)
        .map_or(crate::bridge::item::Provider::Claude, |(provider, _)| {
            provider
        });
    let info = process_info(agent).ok_or("No agent window")?;
    if !foreground_matches(&info, |exe| {
        crate::bridge::scope::provider_of_comm(exe) == Some(provider)
    }) || session_state(paths, agent) != Session::Id(sid.to_owned())
    {
        return Err("Session changed");
    }
    let rec = pane_record(agent, &herdr);
    let pane = &rec["result"]["pane"];
    if pane["pane_id"] != agent || pane["launch_pending"] == true {
        return Err("Session changed");
    }
    match pane["agent_status"].as_str() {
        Some("idle" | "done") => {}
        Some("blocked") => return Err("Agent needs an answer"),
        _ => return Err("Agent is working"),
    }
    let screen = herdr(&[
        "agent", "read", agent, "--source", "visible", "--lines", "24", "--ansi",
    ])
    .ok_or("Prompt cannot be read")?;
    match prompt(&screen, provider) {
        Prompt::Empty => Ok(()),
        Prompt::Draft => Err("You have text in the prompt"),
        Prompt::Unknown => Err("Prompt cannot be read"),
    }
}
pub fn strip_forwards(text: &str) -> String {
    let text = super::envelopes::strip(text);
    crate::extraction::provenance::strip_companion_forwards(&text).unwrap_or(text)
}
pub fn own_words(text: &str) -> String {
    static OPEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"<(pasted_content|system-reminder|command-[\w-]+|local-command-[\w-]+)\b[^>]*>",
        )
        .unwrap()
    });
    let mut typed = String::new();
    let mut at = 0;
    for cap in OPEN.captures_iter(text) {
        let open = cap.get(0).unwrap();
        if open.start() < at {
            continue;
        }
        let close = format!("</{}>", &cap[1]);
        let end = text[open.end()..]
            .find(&close)
            .map(|i| open.end() + i + close.len());
        if let Some(end) = end {
            typed.push_str(&text[at..open.start()]);
            typed.push(' ');
            at = end;
        } else if matches!(&cap[1], "pasted_content" | "system-reminder") {
            typed.push_str(&text[at..open.start()]);
            at = text.len();
            break;
        }
    }
    typed.push_str(&text[at..]);
    strip_forwards(&typed)
        .lines()
        .filter(|line| !line.trim_start().starts_with('>'))
        .collect::<Vec<_>>()
        .join("\n")
}
pub fn typed_by_you(path: &Path, at: u64, quote: Option<&str>) -> bool {
    if path.to_string_lossy().contains("/subagents/") {
        return false;
    }
    let read = || -> Option<Value> {
        let mut f = std::fs::File::open(path).ok()?;
        let mut start = at;
        while start > 0 {
            let step = start.min(65536);
            f.seek(SeekFrom::Start(start - step)).ok()?;
            let mut bytes = vec![0; step as usize];
            f.read_exact(&mut bytes).ok()?;
            if let Some(cut) = bytes.iter().rposition(|b| *b == b'\n') {
                start = start - step + cut as u64 + 1;
                break;
            }
            start -= step;
        }
        f.seek(SeekFrom::Start(start)).ok()?;
        let mut line = String::new();
        BufReader::new(f).read_line(&mut line).ok()?;
        sonic_rs::from_str(&line).ok()
    };
    let Some(e) = read() else {
        return false;
    };
    let text = super::session::message_text(&e["message"]);
    let own = own_words(&text);
    e["type"] == "user"
        && e["isSidechain"] != true
        && e["isMeta"] != true
        && e["entrypoint"].as_str().unwrap_or("cli") == "cli"
        && e["userType"].as_str().unwrap_or("external") == "external"
        && !text.trim_start().starts_with('<')
        && !own.trim().is_empty()
        && quote.is_none_or(|q| {
            own.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains(
                    &q.split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(80)
                        .collect::<String>(),
                )
        })
}
thread_local! {
    /// The agent's pane that a press may draft into, while Rune's panel handles that press.
    static DRAFT_TO: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static DRAFT_PRESS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Handle a person's key or click in Rune's panel. Only in here may Rune type, only an unsent
/// draft, and only into `agent`, the pane this panel was opened beside. Rune's separate window
/// never calls this, so it types nothing.
pub fn with_drafts<T>(agent: Option<&str>, press: impl FnOnce() -> T) -> T {
    struct Restore(Option<String>, bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            DRAFT_TO.with(|to| *to.borrow_mut() = self.0.take());
            DRAFT_PRESS.set(self.1);
        }
    }
    let to = agent.filter(|a| !a.is_empty()).map(str::to_owned);
    let _restore = Restore(DRAFT_TO.with(|d| d.replace(to)), DRAFT_PRESS.replace(true));
    press()
}

pub(super) fn owns_dream_press(agent: Option<&str>) -> bool {
    DRAFT_PRESS.get() && DRAFT_TO.with(|to| to.borrow().as_deref() == agent)
}
/// One line into the prompt of this panel's own Claude, unsent: "Ask the agent". False, and
/// nothing typed, outside a press, for another pane, for text that is not one plain line, or
/// when Claude is not in front there.
pub fn draft_line(agent: Option<&str>, text: &str) -> bool {
    DRAFT_TO.with(|to| to.borrow().is_some()) && send_single_line(agent, text)
}
/// What Rune may ask of herdr. Of all that reaches a terminal: the verified editor action, and
/// inside a press a draft, one line of text at a time with `ctrl+j` between them, which is a new
/// line in the prompt and does not submit. Never `run`, never a prompt, never another key.
fn rune_may(args: &[&str]) -> bool {
    let own = |agent: &str| DRAFT_TO.with(|to| to.borrow().as_deref() == Some(agent));
    match args {
        ["pane", "send-keys", _, "ctrl+g"] => true,
        ["pane", "send-keys", agent, "ctrl+j"] => own(agent),
        ["pane", "send-text", agent, text] | ["pane", "send-text", "--", agent, text] => {
            own(agent) && !text.contains('\n') && valid_draft(text)
        }
        ["pane", "send-text" | "send-keys" | "run", ..] | ["agent", "prompt" | "send-keys", ..] => {
            false
        }
        _ => true,
    }
}
/// This process draws Rune, in its window or in the panel.
fn rune() -> bool {
    std::env::var("CSR_COMPANION_RENDERER").as_deref() == Ok("rune-v3-test")
}
pub fn herdr(args: &[&str]) -> Option<String> {
    if rune() && !rune_may(args) {
        return None;
    }
    let binary = std::env::var_os("HERDR_BIN_PATH").unwrap_or_else(|| "herdr".into());
    let out = Command::new(binary)
        .args(args)
        .output_with_deadline(std::time::Duration::from_secs(5))
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
/// Validation is deliberately non-lossy. No clipping or normalization at the transport boundary.
pub(super) fn valid_draft(text: &str) -> bool {
    static UNSAFE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[\p{Cf}\p{Zl}\p{Zp}]").expect("draft exclusions")
    });
    text.len() <= 16_000
        && text.chars().count() <= 4_000
        && !text.trim().is_empty()
        && !text.chars().any(|c| c != '\n' && c.is_control())
        && !UNSAFE.is_match(text)
}

/// Literal argv transport. A raw line feed can submit to a terminal. Interactive callers
/// must use a receiver-specific draft protocol, or restrict this to a single line.
pub fn send_text(agent: Option<&str>, text: &str) -> bool {
    let Some(a) = agent.filter(|a| !a.is_empty() && !a.starts_with('-')) else {
        return false;
    };
    if !valid_draft(text) {
        return false;
    }
    if text.starts_with('-') {
        herdr(&["pane", "send-text", "--", a, text]).is_some()
    } else {
        herdr(&["pane", "send-text", a, text]).is_some()
    }
}

pub(super) fn send_single_line(agent: Option<&str>, text: &str) -> bool {
    if ask::enabled() {
        // Rune looks who is in front before any draft. The old panel's rule here is its own.
        !text.contains('\n')
            && (!rune() || agent.is_some_and(claude_in_front))
            && send_text(agent, text)
    } else {
        agent.is_some_and(|a| herdr(&["pane", "send-text", a, &one_line(text, 4000)]).is_some())
    }
}
pub fn claude_in_front(agent: &str) -> bool {
    process_info(agent).is_some_and(|info| {
        foreground_matches(&info, |exe| {
            Path::new(exe).file_name().is_some_and(|s| s == "claude")
        })
    })
}

fn process_info(agent: &str) -> Option<Value> {
    herdr(&["pane", "process-info", "--pane", agent]).and_then(|s| serde_json::from_str(&s).ok())
}

fn foreground_matches(info: &Value, matches_executable: impl Fn(&str) -> bool) -> bool {
    let p = &info["result"]["process_info"];
    array(&p["foreground_processes"])
        .iter()
        .find(|r| r["pid"] == p["foreground_process_group_id"])
        .is_some_and(|r| {
            [&r["argv0"], &r["argv"][0]]
                .iter()
                .any(|v| matches_executable(string(v)))
        })
}
pub fn send_draft(agent: Option<&str>, text: &str, named: Option<&str>) -> bool {
    send_draft_for(
        agent,
        text,
        named,
        crate::bridge::item::Provider::Claude,
        None,
    )
}

pub(crate) fn send_draft_for(
    agent: Option<&str>,
    text: &str,
    named: Option<&str>,
    provider: crate::bridge::item::Provider,
    session: Option<(&Paths, &str)>,
) -> bool {
    send_session_draft(agent, text, named, provider, session, false)
}

/// Use after an action has established a specific session. Its last check must
/// still identify that session; a missing reading cannot authorize a new draft.
pub(super) fn send_verified_draft_for(
    agent: Option<&str>,
    text: &str,
    named: Option<&str>,
    provider: crate::bridge::item::Provider,
    session: (&Paths, &str),
) -> bool {
    send_session_draft(agent, text, named, provider, Some(session), true)
}

fn send_session_draft(
    agent: Option<&str>,
    text: &str,
    named: Option<&str>,
    provider: crate::bridge::item::Provider,
    session: Option<(&Paths, &str)>,
    verified: bool,
) -> bool {
    send_draft_to(agent, text, named, |agent| {
        let Some(info) = process_info(agent) else {
            return false;
        };
        foreground_matches(&info, |exe| {
            crate::bridge::scope::provider_of_comm(exe) == Some(provider)
        }) && session.is_none_or(|(paths, sid)| {
            let current = session_from_process(paths, &info, || pane_record(agent, &herdr));
            (!verified || matches!(current, Session::Id(_))) && current.moved_from(sid).is_none()
        })
    })
}

fn send_draft_to(
    agent: Option<&str>,
    text: &str,
    named: Option<&str>,
    in_front: impl FnOnce(&str) -> bool,
) -> bool {
    let Some(agent) = agent.filter(|a| Some(*a) == named) else {
        return false;
    };
    let lines: Vec<String> = text
        .split('\n')
        .map(|s| s.chars().filter(|c| !control(*c)).collect())
        .collect();
    // Rune's guard checks each line again as it goes out: one it would refuse stops the draft
    // here, before a part of it is typed.
    let rune = rune();
    let blank = |s: &str| s.is_empty() || rune && s.trim().is_empty();
    let refused = |s: &String| rune && !blank(s) && !valid_draft(s);
    if lines.iter().any(|s| s.chars().count() > 4000 || refused(s)) || !in_front(agent) {
        return false;
    }
    for (i, line) in lines.iter().enumerate() {
        if i > 0 && herdr(&["pane", "send-keys", agent, "ctrl+j"]).is_none() {
            return false;
        }
        if !blank(line) && herdr(&["pane", "send-text", agent, line]).is_none() {
            return false;
        }
    }
    true
}
pub fn attached_session(paths: &Paths, agent: &str) -> Option<String> {
    attached_session_with(paths, agent, &herdr)
}
fn foreground_args(info: &Value) -> Option<&[Value]> {
    let p = &info["result"]["process_info"];
    let leader = array(&p["foreground_processes"])
        .iter()
        .find(|r| r["pid"] == p["foreground_process_group_id"])?;
    leader["argv"].as_array().map(Vec::as_slice)
}
/// `attached_session` through `call`, the function that runs herdr's CLI.
pub fn attached_session_with(
    paths: &Paths,
    agent: &str,
    call: &dyn Fn(&[&str]) -> Option<String>,
) -> Option<String> {
    let info: Value =
        serde_json::from_str(&call(&["pane", "process-info", "--pane", agent])?).ok()?;
    attached_job(paths, &info, || {
        reported_id(&pane_record(agent, call)).map(str::to_owned)
    })
}

fn pane_record(agent: &str, call: &dyn Fn(&[&str]) -> Option<String>) -> Value {
    call(&["pane", "get", agent])
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_default()
}

fn reported_id(record: &Value) -> Option<&str> {
    let shown = &record["result"]["pane"]["agent_session"];
    (shown["kind"] == "id")
        .then(|| shown["value"].as_str())
        .flatten()
}

fn attached_job(
    paths: &Paths,
    info: &Value,
    reported: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let args = foreground_args(info)?;
    if args.len() < 2 || Path::new(string(&args[0])).file_name()? != "claude" {
        return None;
    }
    let job = if args[1] == "attach" {
        args[2..]
            .iter()
            .map(string)
            .find(|s| !s.starts_with('-'))?
            .to_owned()
    } else if args[1] == "agents" {
        reported()?
    } else {
        return None;
    };
    if job.is_empty() || !job.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return None;
    }
    let state = read_json(
        &paths
            .home
            .join(".claude/jobs")
            .join(job.chars().take(8).collect::<String>())
            .join("state.json"),
    );
    let sid = state["sessionId"].as_str()?;
    (sid.starts_with(&job) && sid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
        .then(|| sid.into())
}
/// The session the agent pane runs now: an attached job's, else the one herdr reports for the
/// pane. A `/clear` or a resume gives Claude a new id and herdr follows it; a pane started with
/// the old one has to move.
pub fn current_session(paths: &Paths, agent: &str) -> Option<String> {
    current_session_with(paths, agent, &herdr)
}
/// `current_session` through `call`, the function that runs herdr's CLI.
pub fn current_session_with(
    paths: &Paths,
    agent: &str,
    call: &dyn Fn(&[&str]) -> Option<String>,
) -> Option<String> {
    if let Some(job) = attached_session_with(paths, agent, call) {
        return Some(job);
    }
    reported_id(&pane_record(agent, call))
        .filter(|sid| super::paths::valid_id(sid))
        .map(str::to_owned)
}
/// What herdr says of the session an agent pane runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session {
    /// It runs this one.
    Id(String),
    /// herdr answered, and the pane has no session: Claude is not running in it.
    Absent,
    /// A call failed or the answer was not one: nothing is known.
    Unknown,
}
impl Session {
    pub(super) fn moved_from(self, sid: &str) -> Option<String> {
        match self {
            Self::Id(next)
                if next != sid
                    && super::paths::vendor_session(sid).is_none_or(|(_, id)| next != id) =>
            {
                Some(next)
            }
            _ => None,
        }
    }
}

/// `current_session` told from "there is none": a failed call or an answer that is not an
/// answer is `Unknown`, and only a pane herdr showed without any session is `Absent`.
pub fn session_state(paths: &Paths, agent: &str) -> Session {
    session_state_with(paths, agent, &herdr)
}
/// `session_state` through `call`, the function that runs herdr's CLI.
pub fn session_state_with(
    paths: &Paths,
    agent: &str,
    call: &dyn Fn(&[&str]) -> Option<String>,
) -> Session {
    let Some(said) = call(&["pane", "process-info", "--pane", agent]) else {
        return Session::Unknown;
    };
    let info = serde_json::from_str(&said).unwrap_or_default();
    session_from_process(paths, &info, || pane_record(agent, call))
}

/// Walk an Antigravity conversation id up to its root interactive user session.
/// Subagents begin with `source: "SYSTEM"` (carrying `sender=<parent-uuid>` in line 1),
/// and side requests carry `<system-reminder>This is a side request`; neither should
/// ever hijack a watching companion pane away from its parent session.
pub(crate) fn resolve_agy_root_session(home: &Path, sid: &str) -> Option<String> {
    let mut cur = sid.to_owned();
    for _ in 0..8 {
        let log = home
            .join(".gemini/antigravity-cli/brain")
            .join(&cur)
            .join(".system_generated/logs/transcript_full.jsonl");
        let Ok(file) = std::fs::File::open(&log) else {
            return Some(cur);
        };
        let mut first = String::new();
        if BufReader::new(file).read_line(&mut first).is_err() || first.trim().is_empty() {
            return Some(cur);
        }
        let Ok(row) = serde_json::from_str::<Value>(&first) else {
            return Some(cur);
        };
        let content = row["content"].as_str().unwrap_or_default();
        if content.contains("<system-reminder>This is a side request") {
            return None;
        }
        if row["source"].as_str() == Some("SYSTEM") {
            let parent = content.split("sender=").nth(1).and_then(|rest| {
                let token = rest
                    .split(|c: char| c.is_ascii_whitespace() || c == '/')
                    .next()
                    .unwrap_or_default();
                super::paths::valid_id(token).then(|| token.to_owned())
            });
            cur = parent.filter(|p| p != &cur)?;
            continue;
        }
        return Some(cur);
    }
    None
}

fn session_from_process(paths: &Paths, info: &Value, get: impl FnOnce() -> Value) -> Session {
    let record = std::cell::LazyCell::new(get);
    if let Some(job) = attached_job(paths, info, || reported_id(&record).map(str::to_owned)) {
        return Session::Id(job);
    }
    let fg_vendor = foreground_args(info)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .and_then(|exe| match Path::new(exe).file_name()?.to_str()? {
            "codex" => Some("codex"),
            "agy" => Some("agy"),
            _ => None,
        });
    let pane = &record["result"]["pane"];
    if !pane.is_object() {
        return Session::Unknown;
    }
    let shown = &pane["agent_session"];
    let vendor =
        fg_vendor.or_else(
            || match shown["agent"].as_str().or_else(|| pane["agent"].as_str()) {
                Some("agy") => Some("agy"),
                Some("codex") => Some("codex"),
                _ => None,
            },
        );
    if let Some(sid) = reported_id(&record).filter(|sid| super::paths::valid_id(sid)) {
        if vendor == Some("agy") {
            return match resolve_agy_root_session(&paths.home, sid) {
                Some(root) => Session::Id(format!("agy:{root}")),
                None => Session::Unknown,
            };
        }
        Session::Id(vendor.map_or_else(|| sid.to_owned(), |provider| format!("{provider}:{sid}")))
    } else if vendor.is_some() {
        Session::Unknown
    } else if !shown.is_object() || !shown["kind"].is_string() {
        Session::Absent
    } else {
        // A session herdr names some other way, or an id that cannot be one: it runs, we cannot say.
        Session::Unknown
    }
}
pub fn keep_like(paths: &Paths, act: &Value, liked: bool, now: f64) -> std::io::Result<()> {
    let key = act["like"].as_str().unwrap_or(string(&act["key"]));
    super::private::append(
        &paths.keep.join("likes.jsonl"),
        &(super::private::dumps(&json!({
            "key": key,
            "source": act.get("like_source").filter(|s| super::truthy(s)).unwrap_or(&act["source"]),
            "title": one_line(string(&act["title"]), 200),
            "liked": liked,
            "at": now,
        })) + "\n"),
        &paths.keep,
    )
}
/// One implicit signal on a Shift Map entry, as csr-engine's likes.rs reads it: `{key:
/// shift:<sig>, source: story_map, signal: expand}`. It counts once per entry there. Nothing is
/// ever sent to Claude.
pub fn keep_shift_signal(paths: &Paths, sig: &str, title: &str, now: f64) -> std::io::Result<()> {
    super::private::append(
        &paths.keep.join("likes.jsonl"),
        &(super::private::dumps(&json!({
            "key": format!("shift:{sig}"),
            "source": "story_map",
            "signal": "expand",
            "title": one_line(title, 200),
            "at": now,
        })) + "\n"),
        &paths.keep,
    )
}
pub fn read_likes(paths: &Paths) -> Value {
    let mut likes = json!({});
    for line in std::fs::read_to_string(paths.keep.join("likes.jsonl"))
        .unwrap_or_default()
        .lines()
    {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            // An expand is no like.
            if v.get("signal").is_some_and(|s| s != "explicit_like") {
                continue;
            }
            if let Some(key) = v["key"].as_str() {
                likes[key] = json!(v["liked"] == true);
            }
        }
    }
    likes
}

pub fn agent_pane(given: Option<&str>) -> Option<String> {
    if let Some(given) = given.filter(|s| !s.is_empty()) {
        return Some(given.into());
    }
    let me = std::env::var("HERDR_PANE_ID").ok()?;
    let said = herdr(&["pane", "neighbor", "--pane", &me, "--direction", "left"])?;
    let value: Value = serde_json::from_str(&said).ok()?;
    value["result"]["pane"]["pane_id"]
        .as_str()
        .or_else(|| value["result"]["pane_id"].as_str())
        .map(str::to_owned)
}
pub fn focus_back() {
    if let Ok(me) = std::env::var("HERDR_PANE_ID") {
        let _ = herdr(&["pane", "focus", "--pane", &me, "--direction", "left"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_agy_subagents_and_side_requests_resolve_to_root_or_unknown() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let write_log = |id: &str, line: Value| {
            let dir = home
                .join(".gemini/antigravity-cli/brain")
                .join(id)
                .join(".system_generated/logs");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("transcript_full.jsonl"), line.to_string() + "\n").unwrap();
        };
        let root = "00000000-0000-4000-8000-000000000101";
        let child = "00000000-0000-4000-8000-000000000102";
        let orphan = "ba56bb1c-1111-4222-8333-444455556666";
        let side = "cc56bb1c-1111-4222-8333-444455556666";
        write_log(
            root,
            json!({"step_index":0,"source":"USER_EXPLICIT","content":"<USER_REQUEST>\nhi\n</USER_REQUEST>"}),
        );
        write_log(
            child,
            json!({"step_index":0,"source":"SYSTEM","content":format!("[Message] timestamp=2026-12-31T19:06:20Z sender={root} priority=HIGH content=go")}),
        );
        write_log(
            orphan,
            json!({"step_index":0,"source":"SYSTEM","content":"headless system start"}),
        );
        write_log(
            side,
            json!({"step_index":0,"source":"USER_EXPLICIT","content":"<USER_REQUEST>\n<system-reminder>This is a side request</system-reminder>"}),
        );
        assert_eq!(resolve_agy_root_session(home, root).as_deref(), Some(root));
        assert_eq!(resolve_agy_root_session(home, child).as_deref(), Some(root));
        assert_eq!(resolve_agy_root_session(home, orphan), None);
        assert_eq!(resolve_agy_root_session(home, side), None);

        let paths = Paths::new(home.into());
        let proc_py = json!({"result": {"process_info": {
            "foreground_process_group_id": 7,
            "foreground_processes": [{"pid": 7, "argv": ["/usr/bin/python3", "bench.py"]}],
        }}})
        .to_string();
        let pane_child = json!({"result": {"pane": {
            "agent": "agy",
            "agent_session": {"agent": "agy", "kind": "id", "value": child}
        }}})
        .to_string();
        let call = |args: &[&str]| match args[..2] {
            ["pane", "process-info"] => Some(proc_py.clone()),
            ["pane", "get"] => Some(pane_child.clone()),
            _ => None,
        };
        assert_eq!(
            session_state_with(&paths, "w1E:p1", &call),
            Session::Id(format!("agy:{root}"))
        );
    }
    #[test]
    fn test_the_current_session_is_the_one_herdr_shows_for_a_plain_claude() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().into());
        let plain = json!({"result": {"process_info": {
            "foreground_process_group_id": 7,
            "foreground_processes": [{"pid": 7, "argv": ["/usr/local/bin/claude"]}],
        }}})
        .to_string();
        let shown = |kind: &str, value: &str| {
            json!({"result": {"pane": {"agent_session": {"kind": kind, "value": value}}}})
                .to_string()
        };
        for (pane, want) in [
            (
                shown("id", "a1325785-854a-45db"),
                Some("a1325785-854a-45db"),
            ),
            (shown("name", "a1325785-854a-45db"), None),
            (shown("id", "../etc"), None),
            (shown("id", ""), None),
            ("not json".into(), None),
        ] {
            let call = |args: &[&str]| match args[..2] {
                ["pane", "process-info"] => Some(plain.clone()),
                ["pane", "get"] => Some(pane.clone()),
                _ => None,
            };
            assert_eq!(
                current_session_with(&paths, "w1:p1", &call).as_deref(),
                want,
                "{pane}"
            );
        }
        assert_eq!(current_session_with(&paths, "w1:p1", &|_| None), None);
    }
}
