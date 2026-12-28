//! Compact at the right moment, for Codex: the rules of Claude's compactor on a Codex thread.
//!
//! - Auto uses Codex's native post-turn compaction. The Stop hook updates the context without
//!   sending a request. Ask plans ([`plan`]) from the rollout ([`rollout`]); a person's press
//!   starts the short-lived run ([`runner`]) that sends a checked request ([`server`]).
//! - SessionStart with the source `compact`, which Codex runs before the next model request, gives
//!   the thread a note of what it was on ([`note`]), once a compaction. Codex runs that hook once
//!   for every compaction since the last request, so the claim is by the compaction, not by the
//!   event. The rollout keeps everything from before a compaction, so the note is made then and
//!   there from it: none lies on disk to go stale or to be mixed up with another compaction's.
//! - PreCompact and PostCompact say who compacts (Codex, the person, CSR) and that it ended.
//! - One JSON file a thread holds the state: `<keep>/codex-compact/codex:<thread>.json`. Both
//!   panels read [`view`] (`data["codex_compact"]`); their buttons call [`act`].
//!
//! The setting follows Claude's ("Compact at the right moment", `/config`) until the person picks
//! one for Codex. Auto configures Codex's documented post-turn threshold for newly opened threads;
//! Ask and Off remove only the threshold CSR owns. Codex's other auto-compact rules are unchanged.
//! `CSR_NO_CODEX_COMPACT=1` stops CSR's hooks and actions; the persisted native setting belongs to Codex.

pub(crate) mod native_config;
pub mod note;
pub mod plan;
pub mod rollout;
pub mod runner;
pub mod server;
#[cfg(test)]
mod tests;

use crate::companion::{
    app::{
        compactor::rules::{num, Setting, NOTICE_HEADER},
        state::k,
    },
    compact_press::Did,
    contract::{Card, Line, Row},
    dreams,
    paths::{self, Paths},
    private, string,
};
use anyhow::{bail, Context, Result};
use fs2::FileExt;
use serde_json::{json, Value};
use std::{
    fs::File,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const FOLDER: &str = "codex-compact";
const CHOICE: &str = "choice.json";
/// A compaction under way for this long has ended without a word.
const COMPACTING_LATE: f64 = 300.;
/// What a run ended with shows for this long.
const SHOWN: f64 = 600.;
const FAULT_SHOWN: f64 = 3600.;
/// A "manual" compaction this soon after CSR asked for one is CSR's.
const INTENT_LIFE: f64 = 30.;
pub const FAULT: &str =
    "Your last message was not answered: CSR's compact stopped it. Send it again.";

/// One thread's files, under the companion's private folder.
#[derive(Clone)]
pub struct Files {
    paths: Paths,
    sid: String,
}

impl Files {
    pub fn new(paths: &Paths, thread: &str) -> Option<Self> {
        paths::valid_id(thread).then(|| Self {
            paths: paths.clone(),
            sid: format!("codex:{thread}"),
        })
    }
    fn of_sid(paths: &Paths, sid: &str) -> Option<Self> {
        Self::new(paths, sid.strip_prefix("codex:")?)
    }
    pub fn sid(&self) -> &str {
        &self.sid
    }
    pub fn thread(&self) -> &str {
        &self.sid["codex:".len()..]
    }
    fn file(&self, kind: &str) -> PathBuf {
        self.paths
            .keep
            .join(FOLDER)
            .join(format!("{}{kind}", self.sid))
    }
    fn write(&self, kind: &str, value: &Value) -> Result<()> {
        private::write_atomic(&self.file(kind), &value.to_string(), &self.paths.keep)?;
        Ok(())
    }
    pub fn state(&self) -> Value {
        paths::read_json(&self.file(".json"))
    }

    /// The lock `kind`, waited for at most `wait`. The kernel frees it when its holder ends,
    /// however it ends, so no lock is ever left behind.
    fn lock(&self, kind: &str, wait: Duration) -> Option<File> {
        let file = private::open_private(&self.file(kind), true, &self.paths.keep).ok()?;
        let until = Instant::now() + wait;
        loop {
            if FileExt::try_lock_exclusive(&file).is_ok() {
                return Some(file);
            }
            if Instant::now() >= until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// This thread's one run.
    pub(crate) fn hold(&self, wait: Duration) -> Option<File> {
        self.lock(".run.lock", wait)
    }

    /// Read, change and write the state as one step: a run and the hooks write it at once.
    pub(crate) fn update(&self, change: impl FnOnce(&mut Value)) -> Result<()> {
        let _lock = self.lock(".state.lock", Duration::from_secs(2));
        let mut state = self.state();
        if !state.is_object() {
            state = json!({"schema": 1, "thread": self.thread(), "state": "idle"});
        }
        change(&mut state);
        self.write(".json", &state)
    }

    /// The state and why, in place of a countdown or an offer.
    pub(crate) fn say(&self, state: &str, why: &str) -> Result<()> {
        self.update(|s| {
            s["state"] = json!(state);
            s["why"] = json!(why);
            s["at"] = json!(paths::now());
            s["ends_at"] = Value::Null;
            s["text"] = Value::Null;
        })
    }

    /// A run begins: nobody has cancelled it, and it has asked for nothing.
    pub(crate) fn unclaim(&self) -> Result<()> {
        self.update(|s| s["claim"] = Value::Null)
    }
    /// `start` (the run, right before its request) and `cancel` (a press) ask for the same thing
    /// in one step under the state's lock: true for the one that came first. With no lock nothing
    /// is decided.
    pub(crate) fn claim(&self, who: &str) -> Result<bool> {
        let _lock = self
            .lock(".state.lock", Duration::from_secs(2))
            .context("the state is locked")?;
        let mut state = self.state();
        if let Some(first) = state["claim"].as_str() {
            return Ok(first == who);
        }
        state["claim"] = json!(who);
        self.write(".json", &state)?;
        Ok(true)
    }
    pub(crate) fn manual(&self, why: &str) -> Result<()> {
        self.say("manual_only", why)
    }

    fn ask(&self, ask: &str) -> Result<()> {
        self.write(".ask", &json!({"ask": ask, "at": paths::now()}))
    }
    /// The button pressed since the last look, once.
    pub(crate) fn take_ask(&self) -> Option<String> {
        let path = self.file(".ask");
        let ask = paths::read_json(&path)["ask"].as_str().map(str::to_owned)?;
        std::fs::remove_file(path).ok()?;
        Some(ask)
    }

    pub fn setting(&self) -> (Setting, &'static str) {
        setting(&self.paths)
    }
    pub(crate) fn log(&self, record: &Value) {
        let _ = dreams::keep(&self.paths, record);
    }
}

fn disabled() -> bool {
    std::env::var("CSR_NO_CODEX_COMPACT").as_deref() == Ok("1")
}

/// The setting for Codex and where it comes from: the person's own choice for Codex, else what
/// `/config` holds for Claude Code, else Claude's default (Ask).
pub fn setting(paths: &Paths) -> (Setting, &'static str) {
    if disabled() {
        return (Setting::Off, "env");
    }
    if let Some(own) = own_setting(paths) {
        return (own, "codex");
    }
    inherited_setting(paths)
}

fn own_setting(paths: &Paths) -> Option<Setting> {
    let own = paths::read_json(&paths.keep.join(FOLDER).join(CHOICE));
    own["mode"].is_string().then(|| Setting::of(&own["mode"]))
}

fn inherited_setting(paths: &Paths) -> (Setting, &'static str) {
    let settings = paths::read_json(&paths.home.join(".claude/settings.json"));
    let claude = settings["pluginConfigs"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| name.split('@').next() == Some("csr-companion"))
        .map(|(_, plugin)| &plugin["options"]["autoCompact"])
        .find(|value| value.is_string());
    match claude {
        Some(value) => (Setting::of(value), "claude"),
        None => (Setting::default(), "default"),
    }
}

fn choice_lock(paths: &Paths) -> Result<File> {
    let path = paths.keep.join(FOLDER).join("choice.lock");
    let file = private::open_private(&path, true, &paths.keep)?;
    lock_soon(&file).context("Codex compact choice is busy")?;
    Ok(file)
}

/// The lock on `file`, waited for a moment. A program that starts somewhere in this process holds
/// a copy of every open file until it runs, so the lock of a choice just made can look taken: a
/// second press then did nothing.
fn lock_soon(file: &File) -> std::io::Result<()> {
    let until = Instant::now() + Duration::from_millis(500);
    loop {
        match FileExt::try_lock_exclusive(file) {
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            done => return done,
        }
    }
}

/// `None` follows Claude's setting again.
pub fn choose(paths: &Paths, setting: Option<Setting>) -> Result<()> {
    if disabled() {
        bail!("Codex compactor is disabled by CSR_NO_CODEX_COMPACT");
    }
    let _guard = choice_lock(paths)?;
    let previous = self::setting(paths).0;
    let effective = setting.unwrap_or_else(|| inherited_setting(paths).0);
    native_config::sync(paths, effective, Path::new("codex"))?;
    let mode = setting.map(Setting::as_str);
    let path = paths.keep.join(FOLDER).join(CHOICE);
    if let Err(error) =
        private::write_atomic(&path, &json!({ "mode": mode }).to_string(), &paths.keep)
    {
        native_config::sync(paths, previous, Path::new("codex"))
            .context("could not restore Codex's previous compact choice")?;
        return Err(error.into());
    }
    Ok(())
}

/// Setup is an explicit opportunity to apply the person's current choice.
pub(crate) fn setup_native(codex: &Path) -> Result<()> {
    let paths = Paths::from_env();
    if disabled() {
        return Ok(());
    }
    let _guard = choice_lock(&paths)?;
    native_config::sync(&paths, setting(&paths).0, codex)
}

/// A successful Claude /config choice also applies when Codex follows Claude.
pub(crate) fn inherited_choice(paths: &Paths, mode: Setting) -> Result<()> {
    if disabled() {
        return Ok(());
    }
    let _guard = choice_lock(paths)?;
    if own_setting(paths).is_none() {
        let (persisted, source) = inherited_setting(paths);
        native_config::sync(
            paths,
            if source == "claude" { persisted } else { mode },
            Path::new("codex"),
        )?;
    }
    Ok(())
}

/// The last compaction in one line: who, and the context before and after it.
pub(crate) fn last_line(last: &Value) -> String {
    let size = |key: &str| last[key].as_f64().map_or("?".into(), k);
    let who = match string(&last["by"]) {
        "csr" => NOTICE_HEADER,
        "you" => "You compacted at",
        "codex" => "Codex compacted at",
        _ => "Compacted at",
    };
    format!("{who} {} → {}", size("before"), size("after"))
}

/// A stopped message in one line. CSR never sends it again itself.
fn fault_line(fault: &Value) -> String {
    match string(&fault["message"]) {
        "" => FAULT.into(),
        said => format!("Not answered: “{said}”. CSR's compact stopped it. Send it again."),
    }
}

/// The newest compaction the rollout holds, as the state keeps it. Who asked for it is what the
/// PreCompact hook wrote; with no such hook it is not known.
pub(crate) fn settle(state: &mut Value, facts: &rollout::Facts) {
    let Some(c) = facts.last_compaction() else {
        return;
    };
    if state["last"]["key"] != c.key.as_str() {
        let pre = &state["pre"];
        let near = pre["at"]
            .as_f64()
            .is_some_and(|at| (c.at - at).abs() < 600.);
        let by = if near { pre["by"].clone() } else { Value::Null };
        let intent = state["intent"]["at"].as_f64();
        let ours = intent.is_some_and(|at| (-1. ..300.).contains(&(c.at - at))) && by != "codex";
        state["last"] = json!({
            "key": c.key, "at": c.at, "before": c.before.map(num),
            "by": if ours { json!("csr") } else { by },
        });
    }
    if let Some(after) = c.after {
        state["last"]["after"] = num(after);
        state["last"]["verified"] = json!(true);
    }
}

// ---------------------------------------------------------------- the hooks

/// One Codex lifecycle event of a main thread in a terminal.
pub struct Event<'a> {
    pub name: &'a str,
    pub thread: &'a str,
    pub turn: Option<&'a str>,
    pub trigger: Option<&'a str>,
    pub source: Option<&'a str>,
    pub rollout: &'a Path,
}

/// `CODEX_HOME` of a rollout: the folder that holds its `sessions`.
fn home_of(rollout: &Path) -> Option<PathBuf> {
    rollout
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "sessions"))
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

/// What the compactor does with a hook. `start` begins a run; `give` writes text for the thread
/// and says whether it went. A failure here never reaches Codex.
pub fn on_hook(
    paths: &Paths,
    event: &Event,
    now: f64,
    start: &mut dyn FnMut(&Files, &str),
    give: &mut dyn FnMut(&str) -> bool,
) -> Result<()> {
    if disabled() {
        return Ok(());
    }
    let (Some(files), Some(home)) = (Files::new(paths, event.thread), home_of(event.rollout))
    else {
        return Ok(());
    };
    match event.name {
        "stop" => {
            let mode = files.setting().0;
            files.update(|s| {
                s["rollout"] = json!(event.rollout);
                s["codex_home"] = json!(home);
                s["stop_at"] = json!(now);
                if s["restore"]["state"] == "waiting" {
                    // A model request went by and the note did not.
                    s["restore"]["state"] = json!("missed");
                }
                if mode != Setting::Suggest {
                    s["state"] = json!("idle");
                    s["text"] = Value::Null;
                }
            })?;
            if mode == Setting::Auto {
                runner::refresh_native(&files, event.rollout)?;
            } else if mode == Setting::Suggest {
                start(&files, event.turn.unwrap_or(""));
            }
            Ok(())
        }
        "pre-compact" => files.update(|s| {
            let ours = s["intent"]["at"]
                .as_f64()
                .is_some_and(|at| (0. ..INTENT_LIFE).contains(&(now - at)));
            let by = match event.trigger {
                Some("auto") => "codex",
                _ if ours => "csr",
                _ => "you",
            };
            s["rollout"] = json!(event.rollout);
            s["codex_home"] = json!(home);
            s["pre"] = json!({"at": now, "by": by, "trigger": event.trigger});
            if by != "csr" {
                s["state"] = json!("compacting");
                s["at"] = json!(now);
                s["ends_at"] = Value::Null;
                s["text"] = json!(match by {
                    "codex" => "Codex compacts by itself.",
                    _ => "Compacting, as you asked.",
                });
            }
        }),
        "post-compact" => files.update(|s| {
            s["restore"] = json!({"state": "waiting", "at": now});
            let ours = s["intent"]["at"].is_number();
            if !ours && s["state"] == "compacting" {
                s["state"] = json!("done");
                s["at"] = json!(now);
                s["text"] = Value::Null;
            }
            if let Some(facts) = rollout::read(event.rollout) {
                settle(s, &facts);
            }
        }),
        "session-start" if event.source == Some("compact") => {
            restore(&files, event, &home, now, give)
        }
        _ => Ok(()),
    }
}

/// Give the thread its note, once a compaction. Codex starts this hook once for every compaction
/// since the last request, and may start them together: the state's lock picks one.
fn restore(
    files: &Files,
    event: &Event,
    home: &Path,
    now: f64,
    give: &mut dyn FnMut(&str) -> bool,
) -> Result<()> {
    let facts = rollout::read(event.rollout).unwrap_or_default();
    let key = facts
        .last_compaction()
        .map_or_else(|| "unknown".to_owned(), |c| c.key.clone());
    let mut mine = false;
    files.update(|s| {
        settle(s, &facts);
        mine = s["restore"]["key"] != key.as_str();
        if mine {
            s["restore"] = json!({"state": "restoring", "at": now, "key": key});
        }
    })?;
    if !mine {
        return Ok(());
    }
    let rows = note::build(&facts, home, event.thread);
    let went = note::text(&rows).map(|text| give(&text));
    files.update(|s| {
        s["restore"]["state"] = json!(match went {
            Some(true) => "restored",
            Some(false) => "missed",
            None => "nothing",
        });
        s["restore"]["rows"] = json!(rows.len());
    })
}

/// Start a run of its own: a new session with no terminal and no pipes, so Codex does not wait
/// for it and does not end it.
pub fn spawn(files: &Files, by: runner::By, turn: &str) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["companion", "bridge", "codex-compact", "run", "--thread"])
        .arg(files.thread())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir("/");
    if by == runner::By::Press {
        command.arg("--press");
    } else if !turn.is_empty() {
        command.args(["--turn", turn]);
    }
    // SAFETY: setsid is async-signal-safe and touches no memory of this process.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    // The Companion lives on: it must not keep a dead child.
    std::thread::spawn(move || child.wait());
    Ok(())
}

// ---------------------------------------------------------------- what the panels show

/// CSR's compaction hooks missing from `hooks.json`.
fn missing_hooks(home: &Path) -> Vec<&'static str> {
    let hooks = paths::read_json(&home.join("hooks.json"));
    [
        ("SessionStart", " session-start"),
        ("Stop", " stop"),
        ("PreCompact", " pre-compact"),
        ("PostCompact", " post-compact"),
    ]
    .into_iter()
    .filter(|(event, arg)| {
        let groups = hooks["hooks"][*event].as_array().into_iter().flatten();
        !groups
            .flat_map(|group| group["hooks"].as_array().into_iter().flatten())
            .filter_map(|hook| hook["command"].as_str())
            .any(|command| {
                crate::uninstall::is_csr_bridge_hook_command(command)
                    && command
                        .trim_end_matches("-local")
                        .trim_end_matches("-memory")
                        .ends_with(arg)
            })
    })
    .map(|(event, _)| event)
    .collect()
}

fn setting_word(setting: Setting) -> &'static str {
    match setting {
        Setting::Off => "Off",
        Setting::Suggest => "Ask",
        Setting::Auto => "Auto",
    }
}

/// What answers a choice, including the current native configuration.
fn chosen(paths: &Paths, setting: Setting) -> String {
    match setting {
        Setting::Auto => native_config::line(native_config::percent(&native_config::home(paths))),
        _ => format!("Codex auto-compact: {}", setting_word(setting)),
    }
}

/// What a panel draws of this thread's compactor; null for a session that is not Codex's.
///
/// `setting` (`Auto`, `Ask`, `Off`) and `setting_from`; `state` (`idle`, `planned`, `offer`,
/// `countdown`, `compacting`, `done`, `cancelled`, `skipped`, `manual_only`, `fault`); `line`,
/// one sentence for that state; `sev`; `context` `{used, window, left, percent, at}`; `target`,
/// where CSR starts to plan; `codex_limit` `{value, source}`, Codex's own line, `unknown` unless
/// the person set it; `seconds_left`; `last` `{line, by, before, after, at}`; `fault` `{line, at}`
/// for an hour after a compaction of CSR's stopped a turn; `restore`
/// `{state, line}`; `hooks` `{missing, untrusted}`; `actions` `[{id, key, label}]`. For a panel
/// with words of its own: `why` and `at` of the state, `ends_at`, `by` who compacts (`csr`, `you`,
/// `codex`), `asked` once a cancel comes too late, `fault.message` as the person sent it.
pub fn view(paths: &Paths, sid: &str, now: f64) -> Value {
    let Some(files) = Files::of_sid(paths, sid) else {
        return Value::Null;
    };
    let s = files.state();
    let (setting, from) = files.setting();
    let home = s["codex_home"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| native_config::home(paths));
    let native = (setting == Setting::Auto).then(|| native_config::percent(&home));
    let native_line = native.map(native_config::line);
    let missing = missing_hooks(&home);
    let age = now - s["at"].as_f64().unwrap_or(0.);
    let mut state = s["state"].as_str().unwrap_or("idle");
    let ends_at = s["ends_at"].as_f64();
    if state == "countdown"
        || (setting == Setting::Auto && matches!(state, "planned" | "offer"))
        || (setting == Setting::Auto
            && matches!(state, "manual_only" | "skipped")
            && s["manual_press_at"].is_null())
        || (state == "compacting" && age > COMPACTING_LATE)
        || (matches!(state, "done" | "skipped" | "cancelled") && age > SHOWN)
        || (setting == Setting::Off && matches!(state, "planned" | "offer" | "manual_only"))
    {
        state = "idle";
    }
    let used = s["context"]["used"].as_f64();
    let window = s["context"]["window"].as_f64();
    let left = ends_at
        .filter(|_| state == "countdown")
        .map(|at| (at - now).ceil().max(0.));
    let why = string(&s["why"]);
    let size = used.zip(window).map_or(String::new(), |(used, window)| {
        format!("{} of {}", k(used), k(window))
    });
    let native_target = native
        .flatten()
        .filter(|percent| *percent > 0)
        .zip(window)
        .map(|(percent, window)| num(window * percent as f64 / 100.));
    let target = s["target"].as_f64();
    let line = match state {
        "countdown" => format!(
            "Compacting in {}s · {size} · {why}",
            left.unwrap_or(0.) as i64
        ),
        "offer" => format!("Compact now? · {size} · {why}"),
        "planned" if why.starts_with("cancelled") => format!("Compact planned · {size} · {why}"),
        "planned" => format!("Compact planned · {size} · waiting: {why}"),
        "compacting" => string(&s["text"]).to_owned(),
        "done" => last_line(&s["last"]),
        "cancelled" => "You cancelled. CSR waits for more context.".into(),
        "skipped" => format!("CSR did not compact: {why}."),
        "manual_only" => format!("CSR cannot compact here. Type /compact in Codex. {why}"),
        "fault" => fault_line(&s["fault"]),
        _ if setting == Setting::Auto => native_line.clone().unwrap_or_default(),
        _ if setting == Setting::Off => "Auto-compact by CSR is off. Codex's own stays on.".into(),
        _ if missing.contains(&"Stop") => {
            "CSR cannot see this session: its Codex hooks are missing.".into()
        }
        _ if s["stop_at"].is_null() => "CSR looks at the context after the next answer.".into(),
        _ => match target {
            Some(target) => format!("Context {size} · CSR plans a compact from {}", k(target)),
            None => format!("Context {size}"),
        },
    };
    let last = s["last"].is_object().then(|| {
        json!({
            "by": s["last"]["by"], "at": s["last"]["at"],
            "before": s["last"]["before"], "after": s["last"]["after"],
            "line": last_line(&s["last"]),
        })
    });
    let fault = s["fault"]["at"]
        .as_f64()
        .filter(|at| now - at < FAULT_SHOWN)
        .map(|at| {
            json!({"at": at, "line": fault_line(&s["fault"]), "message": s["fault"]["message"]})
        });
    // Between the end of a countdown and the request to Codex a cancel still counts.
    let asked = !s["intent"].is_object() || s["claim"].is_string();
    let untrusted = &s["hooks_untrusted"];
    let restore = match string(&s["restore"]["state"]) {
        "waiting" | "restoring" => "CSR gives the thread its notes with your next message.",
        "restored" => "The thread got its notes back.",
        "missed" => "The notes did not reach the thread.",
        "nothing" => "There was nothing to give back.",
        _ if missing.contains(&"SessionStart") => {
            "Notes cannot come back after a compact: a Codex hook is missing."
        }
        _ => "",
    };
    let mut actions = vec![];
    let mut action = |id: &str, key: &str, label: &str| {
        actions.push(json!({"id": id, "key": key, "label": label}));
    };
    match state {
        "countdown" => {
            action("now", "1", "Compact now");
            action("cancel", "0", "Cancel");
        }
        "offer" => {
            action("now", "1", "Compact now");
            action("cancel", "0", "Not now");
        }
        "compacting" if !asked => action("cancel", "0", "Cancel"),
        "idle" | "planned" | "skipped" | "cancelled" if s["rollout"].is_string() => {
            action("now", "C", "Compact now");
        }
        _ => (),
    }
    if from != "env" {
        action("setting", "A", setting_word(setting));
    }
    json!({
        "schema": 1,
        "setting": setting_word(setting),
        "setting_from": from,
        "state": state,
        "line": line,
        "why": why,
        "at": s["at"],
        "by": if s["intent"].is_object() { json!("csr") } else { s["pre"]["by"].clone() },
        "asked": asked,
        "ends_at": ends_at.filter(|_| state == "countdown"),
        "can_set": from != "env",
        "sev": match state {
            "fault" => "red",
            "countdown" | "offer" | "manual_only" => "amber",
            _ => "ok",
        },
        "context": used.map(|used| json!({
            "used": num(used), "window": window.map(num),
            "left": window.map(|w| num((w - used).max(0.))),
            "percent": window.map(|w| (used / w * 100.).round() as i64),
            "at": s["context"]["at"],
        })),
        "target": if setting == Setting::Auto { json!(native_target) } else { s["target"].clone() },
        "codex_limit": if s["codex_limit"].is_object() { s["codex_limit"].clone() }
            else { json!({"value": null, "source": "unknown"}) },
        "seconds_left": left.map(num),
        "native_threshold": native.flatten(),
        "native_line": native_line,
        "last": last,
        "fault": fault,
        "restore": {"state": s["restore"]["state"], "line": restore},
        "hooks": {"missing": missing, "untrusted": untrusted},
        "actions": actions,
    })
}

/// The view's line as the herdr pane's notice, `{line, until}`, while it asks for a look; null
/// otherwise. A second is as long as a countdown's words hold.
pub fn notice(view: &Value, now: f64) -> Value {
    match view["state"].as_str() {
        Some("countdown") => json!({"line": view["line"], "until": now + 1.}),
        Some("offer" | "planned" | "compacting" | "done" | "cancelled" | "skipped" | "fault") => {
            json!({"line": view["line"], "until": now + 30.})
        }
        // Only once there is something to compact: it is not news on every page.
        Some("manual_only")
            if view["context"]["used"]
                .as_f64()
                .zip(view["target"].as_f64())
                .is_some_and(|(used, target)| used >= target) =>
        {
            json!({"line": view["line"], "until": now + 30.})
        }
        _ if view["fault"].is_object() => {
            json!({"line": view["fault"]["line"], "until": now + 30.})
        }
        _ => Value::Null,
    }
}

/// The view as a card of the render contract.
pub fn card(view: &Value) -> Card {
    let mut lines = vec![];
    let mut line = |text: &str, style: &'static str| {
        if !text.is_empty() {
            lines.push(Line {
                text: text.into(),
                style,
            });
        }
    };
    line(string(&view["line"]), "body");
    if view["fault"].is_object() && view["state"] != "fault" {
        line(string(&view["fault"]["line"]), "gold");
    }
    if view["state"] != "done" {
        line(string(&view["last"]["line"]), "dim");
    }
    line(string(&view["restore"]["line"]), "dim");
    if let Some(native) = view["native_line"].as_str() {
        if native != string(&view["line"]) {
            line(native, "caption");
        }
    } else {
        line(
            &match view["codex_limit"]["value"].as_f64() {
                Some(limit) => format!("Codex's own compact: at {}", k(limit)),
                None => "Codex's own compact: on, its limit is unknown".into(),
            },
            "caption",
        );
    }
    if !crate::companion::array(&view["hooks"]["untrusted"]).is_empty() {
        line("Codex waits for you to trust CSR's hooks: /hooks", "gold");
    }
    let context = &view["context"];
    let rows = context["percent"].as_f64().map(|percent| Row {
        label: "Context".into(),
        value: percent / 100.,
        text: format!(
            "{} of {}",
            k(context["used"].as_f64().unwrap_or(0.)),
            k(context["window"].as_f64().unwrap_or(0.))
        ),
        tone: string(&view["sev"]).into(),
    });
    Card {
        id: "compact",
        title: "Auto-compact".into(),
        tag: view["setting"].as_str().map(str::to_owned),
        tone: view["sev"].as_str().map(str::to_owned),
        lines,
        rows: rows.into_iter().collect(),
        ring: None,
    }
}

/// A press on one of `view`'s actions, and what came of it.
pub fn press(paths: &Paths, sid: &str, id: &str) -> Result<Did> {
    let Some(files) = Files::of_sid(paths, sid) else {
        bail!("not a Codex session");
    };
    let state = files.state();
    // A run that counts down reads the press itself.
    let running = files.hold(Duration::ZERO).is_none();
    Ok(match id {
        "cancel" if running => {
            if !files.claim("cancel")? {
                return Ok(Did::Late);
            }
            files.ask("cancel")?;
            Did::Cancelled
        }
        // The run ended between the picture and the press.
        "cancel" if matches!(string(&state["state"]), "compacting" | "done" | "fault") => Did::Late,
        "cancel" => {
            files.update(|s| s["cancelled_at"] = s["context"]["used"].clone())?;
            files.say("cancelled", "you cancelled")?;
            Did::Cancelled
        }
        "now" if running => {
            Did::Failed("A compact check is running. Try again when it ends.".into())
        }
        "now" if state["rollout"].is_string() => {
            spawn(&files, runner::By::Press, "")?;
            Did::Now
        }
        "now" => Did::Failed("There is no answer in this session yet.".into()),
        "setting" | "auto" | "ask" | "off" => {
            let next = match (id, files.setting().0) {
                ("auto", _) | ("setting", Setting::Suggest) => Setting::Auto,
                ("ask", _) | ("setting", Setting::Off) => Setting::Suggest,
                _ => Setting::Off,
            };
            choose(paths, Some(next))?;
            Did::Set
        }
        other => bail!("no such action: {other}"),
    })
}

/// [`press`], and the classic panel's words for it.
pub fn act(paths: &Paths, sid: &str, id: &str) -> Result<String> {
    let counting = Files::of_sid(paths, sid).is_some_and(|f| f.state()["state"] == "countdown");
    Ok(match press(paths, sid, id)? {
        Did::Cancelled if counting => "Compact cancelled".into(),
        Did::Cancelled => "Not now. CSR waits for more context".into(),
        Did::Late => "Too late: the compact has started".into(),
        Did::Now => "Compacting now".into(),
        Did::Set => chosen(paths, setting(paths).0),
        Did::Nothing => "There is no compact to cancel".into(),
        Did::Failed(why) => why,
    })
}

// ---------------------------------------------------------------- the command line

#[derive(clap::Subcommand, Debug)]
pub enum Cmd {
    /// Show the compactor's state for a Codex thread.
    Status {
        #[arg(long)]
        thread: String,
    },
    /// Choose for every Codex session: auto, ask, off, or same (follow Claude Code's setting).
    Set { mode: String },
    /// Compact a thread now, when it is idle.
    Now {
        #[arg(long)]
        thread: String,
    },
    /// Cancel a countdown, or put an offer away.
    Cancel {
        #[arg(long)]
        thread: String,
    },
    /// One turn end, as the Stop hook starts it.
    #[command(hide = true)]
    Run {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        turn: Option<String>,
        #[arg(long)]
        press: bool,
    },
}

pub fn run_cli(command: &Cmd) -> Result<()> {
    let paths = Paths::from_env();
    match command {
        Cmd::Status { thread } => {
            let shown = view(&paths, &format!("codex:{thread}"), paths::now());
            println!("{}", serde_json::to_string_pretty(&shown)?);
        }
        Cmd::Set { mode } => {
            let setting = match mode.as_str() {
                "auto" => Some(Setting::Auto),
                "ask" => Some(Setting::Suggest),
                "off" => Some(Setting::Off),
                "same" => None,
                _ => bail!("choose auto, ask, off or same"),
            };
            choose(&paths, setting)?;
            println!("{}", chosen(&paths, self::setting(&paths).0));
        }
        Cmd::Now { thread } => println!("{}", act(&paths, &format!("codex:{thread}"), "now")?),
        Cmd::Cancel { thread } => {
            println!("{}", act(&paths, &format!("codex:{thread}"), "cancel")?);
        }
        Cmd::Run {
            thread,
            turn,
            press,
        } => {
            let Some(files) = Files::new(&paths, thread) else {
                bail!("not a thread id");
            };
            let by = if *press {
                runner::By::Press
            } else {
                runner::By::Stop
            };
            runner::run(
                &files,
                by,
                turn.as_deref(),
                &runner::Timing::default(),
                &mut |home| Ok(Box::new(server::Socket::open(home)?)),
            )?;
        }
    }
    Ok(())
}
