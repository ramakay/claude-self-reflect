//! "Where the work stands": the four lines of the sheet a tap on the masthead name opens
//! (DESIGN §4). Each line names its source; the pane works in any repo, so the release charter
//! and `.plans/` files are never a source.
//!
//! - Done: the session story's newest entry (its claim; "(not checked)" when no receipt grounds
//!   it), else the commits in the session's repo since its last compaction or 12 hours ago.
//! - Now: live bridge worker runs and running API-lane workers, else the session's turn state.
//! - Next: the bridge's next task, else the dreamer's next step for a should-be item, else
//!   "Unknown."
//! - Blocked: only what stops work: asks waiting for you.
//!
//! The commit count comes from `git log`, run on a thread with a [`GIT_TIMEOUT`] limit and kept
//! for [`GIT_EVERY`] seconds: a frame only reads what the last run found.
use super::render::instrument::Composition;
use super::{array, string};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The sheet's title: the story card's own title, so one title means one thing.
pub const TITLE: &str = "Where the work stands";
/// The longest `git log` may take.
pub const GIT_TIMEOUT: Duration = Duration::from_millis(300);
/// How long a commit count is kept before a frame asks for a new one.
pub const GIT_EVERY: f64 = 60.;
/// The window the commit count looks back at most.
pub const GIT_WINDOW: f64 = 12. * 3600.;

/// One line of the sheet: its label, its sentence, quiet words after it, and its source.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub label: String,
    pub text: String,
    #[serde(default)]
    pub note: String,
    pub source: String,
}

/// Commits in the session's repo since `since`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Commits {
    pub count: usize,
    pub since: f64,
}

/// What the four lines read, gathered from the composition.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// The story's newest entry: its claim, and whether a receipt grounds it.
    pub story: Option<(String, bool)>,
    pub commits: Option<Commits>,
    /// Live bridge worker runs: (vendor, run label).
    pub runs: Vec<(String, String)>,
    /// API-lane workers running on this Mac.
    pub api: usize,
    pub busy: bool,
    pub next_task: Option<String>,
    pub next_step: Option<String>,
    pub asks: usize,
}

impl Facts {
    /// From the composition, the session's data `s`, and the commit count the last `git log`
    /// found.
    pub fn of(c: &Composition, s: &Value, commits: Option<Commits>) -> Facts {
        let story = c.shifts.iter().find_map(|e| {
            let claim = string(&e["claim"]).trim();
            (!claim.is_empty()).then(|| (claim.to_owned(), e["grounded"] == true))
        });
        let runs = c
            .bridge
            .team
            .iter()
            .filter(|m| !m.you && matches!(m.state.as_str(), "running" | "busy"))
            .filter_map(|m| {
                m.run
                    .as_ref()
                    .map(|r| (m.vendor().to_owned(), r.label.clone()))
            })
            .collect();
        let next_step = c
            .should_be
            .iter()
            .find_map(|i| i["next"].as_str().map(str::trim).filter(|t| !t.is_empty()))
            .map(str::to_owned);
        Facts {
            story,
            commits,
            runs,
            api: c.credit.as_ref().map_or(0, |cr| cr.active),
            busy: s["busy"] == true,
            next_task: c
                .bridge
                .card
                .next_task
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned),
            next_step,
            asks: c.bridge.card.waiting_rows.len(),
        }
    }
}

/// `text` as a sentence: a capital first letter and a full stop.
pub fn sentence(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The local clock time of `at`, `09:10`.
pub fn clock(at: f64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(at as i64, 0)
        .single()
        .map_or_else(String::new, |t| t.format("%H:%M").to_string())
}

/// The four lines: Done, Now, Next, Blocked.
pub fn lines(f: &Facts) -> Vec<Line> {
    let done = match (&f.story, f.commits) {
        (Some((claim, grounded)), _) => Line {
            label: "Done".into(),
            text: sentence(claim),
            note: if *grounded {
                String::new()
            } else {
                "(not checked)".into()
            },
            source: "the session story's newest entry".into(),
        },
        (None, Some(c)) => Line {
            label: "Done".into(),
            text: if c.count == 0 {
                format!("No commits in this repo since {}.", clock(c.since))
            } else {
                format!(
                    "{} in this repo since {}.",
                    plural(c.count, "commit", "commits"),
                    clock(c.since)
                )
            },
            note: String::new(),
            source: "git log in the session's folder".into(),
        },
        (None, None) => Line {
            label: "Done".into(),
            text: "Unknown.".into(),
            note: String::new(),
            source: "no story yet, and git log gave no answer".into(),
        },
    };
    let mut now = vec![];
    if let Some((vendor, label)) = f.runs.first() {
        now.push(format!("{vendor} runs \"{label}\"."));
        if f.runs.len() > 1 {
            now.push(format!(
                "{} more.",
                plural(f.runs.len() - 1, "worker runs", "workers run")
            ));
        }
    }
    if f.api > 0 {
        now.push(format!(
            "{}.",
            plural(f.api, "API worker runs", "API workers run")
        ));
    }
    let now = if now.is_empty() {
        Line {
            label: "Now".into(),
            text: if f.busy {
                "Claude works on your prompt.".into()
            } else {
                "Claude waits for your prompt.".into()
            },
            note: String::new(),
            source: "the session's turn state".into(),
        }
    } else {
        Line {
            label: "Now".into(),
            text: now.join(" "),
            note: String::new(),
            source: "bridge runs and API-lane live files".into(),
        }
    };
    let next = match (&f.next_task, &f.next_step) {
        (Some(task), _) => Line {
            label: "Next".into(),
            text: sentence(task),
            note: String::new(),
            source: "the bridge's next task".into(),
        },
        (None, Some(step)) => Line {
            label: "Next".into(),
            text: sentence(step),
            note: String::new(),
            source: "the dreamer's last look".into(),
        },
        (None, None) => Line {
            label: "Next".into(),
            text: "Unknown.".into(),
            note: String::new(),
            source: "no bridge task and no next step from a look".into(),
        },
    };
    let blocked = Line {
        label: "Blocked".into(),
        text: match f.asks {
            0 => "Nothing blocks the work.".into(),
            1 => "1 ask waits for you.".into(),
            n => format!("{n} asks wait for you."),
        },
        note: String::new(),
        source: "bridge asks that wait for you".into(),
    };
    vec![done, now, next, blocked]
}

/// Where the commit window starts: the session's last compaction, or 12 hours ago if later.
pub fn window_start(s: &Value, now: f64) -> f64 {
    array(&s["compacts"])
        .iter()
        .filter_map(Value::as_f64)
        .fold(now - GIT_WINDOW, f64::max)
}

/// Commit times (`%ct`, one a line) at or after `since`, counted.
pub fn count_since(out: &str, since: f64) -> usize {
    out.lines()
        .filter_map(|l| l.trim().parse::<f64>().ok())
        .filter(|t| *t >= since)
        .count()
}

/// `git log` in `cwd`: the newest 500 commit times, or `None` when git fails or takes longer
/// than `timeout` (the process is then killed).
pub fn git_times(cwd: &Path, timeout: Duration) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["log", "--max-count=500", "--format=%ct"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(Some(_)) => return None,
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    Some(out)
}

/// What the last `git log` of a folder found: when it was asked, and its output.
type GitKept = HashMap<PathBuf, (f64, Option<String>)>;

fn git_kept() -> &'static Mutex<GitKept> {
    static KEPT: OnceLock<Mutex<GitKept>> = OnceLock::new();
    KEPT.get_or_init(Default::default)
}

/// The commits in `cwd` since `since`, as the last `git log` found them. A count older than
/// [`GIT_EVERY`] asks a thread for a new one; this call never waits for git.
pub fn commits(cwd: &Path, since: f64, now: f64) -> Option<Commits> {
    if cwd.as_os_str().is_empty() || !cwd.is_dir() {
        return None;
    }
    let mut kept = git_kept().lock().unwrap_or_else(|e| e.into_inner());
    let entry = kept.get(cwd).cloned();
    if entry
        .as_ref()
        .is_none_or(|(at, _)| now - at >= GIT_EVERY || now < *at)
    {
        // Asked now, so the next frames do not start a second run while this one works.
        let out = entry.as_ref().and_then(|(_, out)| out.clone());
        kept.insert(cwd.to_path_buf(), (now, out));
        if kept.len() > 64 {
            kept.retain(|_, (at, _)| now - *at < GIT_EVERY);
        }
        let cwd = cwd.to_path_buf();
        std::thread::spawn(move || {
            let out = git_times(&cwd, GIT_TIMEOUT);
            let mut kept = git_kept().lock().unwrap_or_else(|e| e.into_inner());
            kept.insert(cwd, (now, out));
        });
    }
    let out = entry.and_then(|(_, out)| out)?;
    Some(Commits {
        count: count_since(&out, since),
        since,
    })
}

#[cfg(test)]
#[path = "stands_tests.rs"]
mod tests;
