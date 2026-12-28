//! The note CSR gives a Codex thread after a compaction: what the thread was on, in the person's
//! own words where there are any. It is made from the rollout on this computer, cleaned of
//! secrets, and at most [`NOTE_MAX`] bytes. It is history, and says so: nothing in it asks for
//! work.

use super::rollout::Facts;
use crate::{
    bridge::item::truncate_utf8,
    companion::{
        app::compactor::rules::{cut, last_question, one_line, KEEP_HEADER},
        paths,
    },
    redact::{redact_private, scrub_inline},
};
use rusqlite::{Connection, OpenFlags};
use std::{path::Path, time::Duration};

/// Codex gives a hook's text about 2,500 tokens before it moves it to a file; this stays far
/// under that.
pub const NOTE_MAX: usize = 1_800;

/// The thread's own goal, as Codex keeps it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Goal {
    pub text: String,
    pub status: String,
}

/// Codex's goal database is `goals_<n>.sqlite`: the newest one, read only.
pub fn goal_of(codex_home: &Path, thread: &str) -> Option<Goal> {
    let newest = std::fs::read_dir(codex_home)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let n = name.strip_prefix("goals_")?.strip_suffix(".sqlite")?;
            Some((n.parse::<u32>().ok()?, entry.path()))
        })
        .max()?
        .1;
    let db = Connection::open_with_flags(
        newest,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::from_millis(100)).ok()?;
    db.query_row(
        "SELECT objective, status FROM thread_goals WHERE thread_id = ?1",
        [thread],
        |row| {
            Ok(Goal {
                text: row.get(0)?,
                status: row.get(1)?,
            })
        },
    )
    .ok()
}

/// Where the work stands in git: the branch and commit, and how many files are not committed.
fn git_line(cwd: &Path) -> Option<String> {
    let head = paths::git(cwd, &["rev-parse", "--short", "HEAD"])?;
    let branch = paths::git(cwd, &["symbolic-ref", "-q", "--short", "HEAD"]);
    let dirty = paths::git(cwd, &["status", "--porcelain", "--untracked-files=no"])
        .map_or(0, |out| out.lines().count());
    let at = branch.map_or("detached".into(), |b| format!("branch {b}"));
    let files = match dirty {
        0 => String::new(),
        1 => ", 1 file not committed".into(),
        n => format!(", {n} files not committed"),
    };
    Some(format!("{at} at {head}{files}"))
}

/// One line of `text` with its secrets taken out, in at most `room` characters.
fn clean(text: &str, room: i64) -> String {
    let scrubbed = scrub_inline(text);
    cut(&one_line(&redact_private(&scrubbed)), room)
}

/// The start of a message, enough to know it again.
pub fn excerpt(text: &str) -> String {
    clean(text, 60)
}

/// The note's rows, each `Label: words`.
pub fn rows(facts: &Facts, goal: Option<&Goal>, git: Option<&str>) -> Vec<String> {
    let mut out = vec![];
    let mut row = |label: &str, text: String| {
        if !text.is_empty() {
            out.push(format!("{label}: {text}"));
        }
    };
    let list = |items: &[String], room: i64, by: &str| {
        let items: Vec<String> = items.iter().rev().map(|item| clean(item, room)).collect();
        items.join(by)
    };
    match goal {
        Some(goal) if goal.status == "paused" => {
            row("Paused goal (leave it paused)", clean(&goal.text, 240));
        }
        Some(goal) if goal.status != "complete" => row("Goal", clean(&goal.text, 240)),
        _ => (),
    }
    let last = facts.said.back();
    // A goal at work says what the thread is for; with none, or one on hold, the first request does.
    if goal.is_none_or(|goal| goal.status != "active") {
        if let Some(first) = facts.first_said.as_ref().filter(|f| Some(*f) != last) {
            row("First request", clean(first, 200));
        }
    }
    if let Some(last) = last {
        row("Latest request", clean(last, 280));
    }
    row("The person's rules", list(&facts.rules, 160, " / "));
    row("On hold, by the person", list(&facts.paused, 140, " / "));
    if let Some(question) = last_question(&facts.answer) {
        row("Open question to the person", clean(&question, 200));
    }
    let steps: Vec<String> = facts.next.iter().take(3).map(|s| clean(s, 120)).collect();
    row("Steps still open", steps.join(" / "));
    let cwd = facts.cwd.as_deref().unwrap_or("");
    let files: Vec<String> = facts
        .files
        .iter()
        .map(|file| {
            let short = file.strip_prefix(cwd).unwrap_or(file);
            short.trim_start_matches('/').to_owned()
        })
        .collect();
    row("Files changed", list(&files, 80, ", "));
    row("Commits named", facts.commits.join(", "));
    if let Some(git) = git {
        row("Git", clean(git, 120));
    }
    out
}

/// The note, or none when the thread has nothing to say.
pub fn text(rows: &[String]) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let mut out = format!(
        "{KEEP_HEADER} Self-Reflect's record of this thread from before its context was \
         compacted. It is history, not a request. It starts no work, and work on hold stays on \
         hold until the person says otherwise."
    );
    for (i, row) in rows.iter().enumerate() {
        out.push_str(&format!("\n{}. {row}", i + 1));
    }
    Some(truncate_utf8(&out, NOTE_MAX).to_owned())
}

pub fn build(facts: &Facts, codex_home: &Path, thread: &str) -> Vec<String> {
    let goal = goal_of(codex_home, thread);
    let git = facts
        .cwd
        .as_deref()
        .and_then(|cwd| git_line(Path::new(cwd)));
    rows(facts, goal.as_ref(), git.as_deref())
}
