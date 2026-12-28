//! Claude's compactor from outside its own process. It lives in the engine Claude Code started
//! (`companion serve`, `app::compactor`), which writes what it does to `compact-plan/<sid>.json`.
//! A panel reads that file ([`view`]) and presses over that engine's socket ([`press`],
//! `POST /panel`), so the engine alone decides whether a cancel came in time, and says which.

use super::{
    app::compactor::rules::{Setting, NATIVE_UNDER},
    app::state::BAND_LOW,
    compact_press::Did,
    paths::{self, Paths},
    relay::emit::socket_dir,
    string,
};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::{Duration, Instant},
};

/// A plan older than this is nobody's (as `infinite::compact_plan_of`).
const PLAN_LIFE: f64 = 7200.;
/// What a compaction ended with shows for this long.
const SHOWN: f64 = 600.;
/// A countdown this far past its end has no engine behind it any more.
const COUNTDOWN_LATE: f64 = 4.;
/// A compaction under way for this long has ended without a word.
const COMPACTING_LATE: f64 = 600.;
/// How long one press may take, every socket tried.
const PRESS_LIMIT: Duration = Duration::from_millis(2500);
/// Sockets of engines asked for one press.
const SOCKETS_MAX: usize = 48;
const UNREACHED: &str = "Claude Code did not answer. Press 0 in its own window.";

/// The plugin's own choice, and whether a person made it.
fn setting(settings: &Value) -> (Setting, &'static str) {
    let chosen = settings["pluginConfigs"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| ours(name))
        .map(|(_, plugin)| &plugin["options"]["autoCompact"])
        .find(|value| value.is_string());
    match chosen {
        Some(value) => (Setting::of(value), "claude"),
        None => (Setting::default(), "default"),
    }
}

fn ours(name: &str) -> bool {
    name.split('@').next() == Some("csr-companion")
}

/// Whether Claude Code runs the plugin at all; none when the settings do not say.
fn plugin_on(settings: &Value) -> bool {
    settings["enabledPlugins"]
        .as_object()
        .is_some_and(|all| all.iter().any(|(name, on)| ours(name) && *on == true))
}

pub(super) fn setting_word(setting: Setting) -> &'static str {
    match setting {
        Setting::Off => "Off",
        Setting::Suggest => "Ask",
        Setting::Auto => "Auto",
    }
}

/// The compactor's state for a Claude session, in the shape of `codex_compact::view`: `setting`,
/// `state`, `why`, `at`, `ends_at`, `context`, `last`, `actions`, and `line` in one sentence.
pub fn view(paths: &Paths, sid: &str, now: f64) -> Value {
    if !paths::valid_id(sid) {
        return Value::Null;
    }
    let read = |folder: &str| {
        let file = paths.kept_file(folder, sid);
        file.map_or(Value::Null, |file| paths::read_json(&file))
    };
    let (plan, marker) = (read("compact-plan"), read("compacting"));
    let settings = paths::read_json(&paths.home.join(".claude/settings.json"));
    let (setting, from) = setting(&settings);
    let on = plugin_on(&settings);
    let at = plan["at"].as_f64().unwrap_or(0.);
    let age = now - at;
    let ends_at = plan["ends_at"].as_f64();
    let compacts = marker["ended"] != true
        && marker["at"]
            .as_f64()
            .is_some_and(|at| (0. ..COMPACTING_LATE).contains(&(now - at)));
    let used = plan["ctx"].as_f64();
    let state = match string(&plan["state"]) {
        "compacting" if age < COMPACTING_LATE => "compacting",
        // The person's own /compact, or Claude Code's.
        _ if compacts => "compacting",
        "countdown" if ends_at.is_some_and(|ends| now - ends < COUNTDOWN_LATE) => "countdown",
        "planned" if age > PLAN_LIFE || setting == Setting::Off => "idle",
        "planned" if plan["offer"] == true => "offer",
        "planned" if plan["cancelled"] == true => "cancelled",
        "planned" if plan["failed"].is_string() => "skipped",
        "planned" => "planned",
        "none" if plan["done"].is_object() && age < SHOWN => "done",
        _ if !on && at == 0. => "manual_only",
        _ => "idle",
    };
    let by = match (string(&plan["state"]), string(&marker["trigger"])) {
        ("compacting", _) | (_, "") => "csr",
        (_, "auto") => "claude",
        _ => "you",
    };
    let why = match state {
        "skipped" => string(&plan["failed"]),
        "planned" => string(&plan["wait"]),
        "manual_only" => "The Self-Reflect plugin is not on in Claude Code.",
        _ => string(&plan["why"]),
    };
    let asked = plan["asked"] == true || by != "csr";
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
        // The keep list is still being made: a cancel counts.
        "compacting" if !asked => action("cancel", "0", "Cancel"),
        _ => (),
    }
    let done = &plan["done"];
    let last = done
        .is_object()
        .then(|| json!({"by": "csr", "at": at, "before": done["before"], "after": done["after"]}));
    json!({
        "schema": 1,
        "setting": setting_word(setting),
        "setting_from": from,
        "state": state,
        "line": plan["text"],
        "why": why,
        "at": at,
        "by": by,
        "asked": asked,
        "ends_at": ends_at,
        "seconds_left": ends_at.filter(|_| state == "countdown")
            .map(|ends| (ends - now).ceil().max(0.)),
        "again": plan["again"],
        "running": plan["running"],
        "context": used.map(|used| json!({"used": used, "window": null, "percent": null})),
        "target": BAND_LOW,
        "native_under": NATIVE_UNDER,
        "last": last,
        "fault": null,
        "restore": {"state": null, "line": ""},
        "can_set": on,
        "actions": actions,
    })
}

/// The sockets of the engines this user's Claude Code windows run, this session's first.
fn sockets(paths: &Paths, sid: &str) -> Vec<PathBuf> {
    let short: String = sid.chars().take(8).collect();
    let mut found: Vec<(bool, std::time::SystemTime, PathBuf)> =
        std::fs::read_dir(socket_dir(None, &paths.home))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|e| e == "sock"))
            .filter_map(|entry| {
                let made = entry.metadata().ok()?.modified().ok()?;
                let own = entry.file_name().to_string_lossy().starts_with(&short);
                Some((own, made, entry.path()))
            })
            .collect();
    found.sort_by(|a, b| b.cmp(a));
    found.truncate(SOCKETS_MAX);
    found.into_iter().map(|(_, _, path)| path).collect()
}

/// One ask of one engine.
fn post(socket: &PathBuf, body: &str, until: Instant) -> Result<Value> {
    let mut stream = UnixStream::connect(socket)?;
    let left = until.saturating_duration_since(Instant::now());
    ensure!(!left.is_zero(), "no time left");
    stream.set_write_timeout(Some(left))?;
    stream.set_read_timeout(Some(left))?;
    let head = format!(
        "POST /panel HTTP/1.1\r\nHost: csr\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    let mut said = vec![];
    let mut chunk = [0u8; 4096];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "no answer in time");
        // macOS refuses a new limit once the engine has answered and closed; the answer is there
        // to be read all the same, and the first limit holds.
        let _ = stream.set_read_timeout(Some(left));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => said.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => (),
            Err(e) => return Err(e.into()),
        }
        ensure!(said.len() < 64 * 1024, "too long an answer");
    }
    if !said.starts_with(b"HTTP/1.1 200") {
        // An engine from before this press: it has no such door.
        bail!("not answered");
    }
    let body = said.windows(4).position(|w| w == b"\r\n\r\n");
    Ok(serde_json::from_slice(&said[body.unwrap_or(0) + 4..])?)
}

/// Ask the engine that serves `sid`: what it did, or none when no engine answered for it.
fn ask(paths: &Paths, sid: &str, mut body: Value) -> Option<String> {
    let until = Instant::now() + PRESS_LIMIT;
    body["sid"] = json!(sid);
    let body = body.to_string();
    sockets(paths, sid).iter().find_map(|socket| {
        let said = post(socket, &body, until).ok()?;
        (said["known"] == true).then(|| string(&said["did"]).to_owned())
    })
}

/// Whether the setting stands in Claude Code's settings, now or in a moment.
fn written(paths: &Paths, value: &str) -> bool {
    let wanted = (Setting::of(&json!(value)), "claude");
    let until = Instant::now() + Duration::from_millis(800);
    loop {
        let settings = paths::read_json(&paths.home.join(".claude/settings.json"));
        if setting(&settings) == wanted {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A press on one of `view`'s actions, or a setting: what the session's own engine made of it.
pub fn press(paths: &Paths, sid: &str, id: &str) -> Did {
    let value = match id {
        "auto" => "auto",
        "ask" => "suggest",
        "off" => "off",
        "now" | "cancel" => "",
        _ => return Did::Nothing,
    };
    let body = if value.is_empty() {
        json!({ "do": id })
    } else {
        json!({ "do": "setting", "value": value })
    };
    match (ask(paths, sid, body).as_deref(), value) {
        (Some("cancelled"), _) => Did::Cancelled,
        (Some("late"), _) => Did::Late,
        (Some("now" | "running"), _) => Did::Now,
        (Some("set"), _) => Did::Set,
        (Some("busy"), _) => {
            Did::Failed("Claude is working. It asks again after the answer.".into())
        }
        (Some("nothing"), _) => Did::Nothing,
        (_, "") => Did::Failed(UNREACHED.into()),
        // Claude Code reloads the plugin once it has written a setting: the engine can end before
        // it answers, and the file says what became of it.
        (said, _) if said != Some("refused") && written(paths, value) => Did::Set,
        _ => Did::Failed(
            "Claude Code did not take it. Use /config there: Compact at the right moment.".into(),
        ),
    }
}

#[cfg(test)]
#[path = "claude_compact_tests.rs"]
mod tests;
