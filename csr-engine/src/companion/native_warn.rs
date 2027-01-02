//! When Claude Code's own auto-compact beats CSR's compactor, CSR says so once, with the count,
//! and says how to let CSR lead. Advice only: CSR never edits settings.json.
//!
//! With `autoCompactWindow: 300000` the native compaction fires near 267k (the window less
//! `NATIVE_UNDER`). CSR's compactor acts at a turn end, from `force_at` (247k), so a long turn
//! that crosses it without ending is compacted natively first.
//!
//! Evidence, all of it already on disk:
//!  - the ledger `native-wins.jsonl` in the companion's folder: the compactor's `marker` hook
//!    writes one line for every compaction Claude Code starts on its own (`trigger: "auto"`),
//!    with the compactor's setting at that moment. No transcript is read to count them.
//!  - the window in force, read as the compactor and the Context bar read it.
//!
//! The gate shows the warning only when a window is in force, the window less 33k sits at or
//! below the band's high edge (a window far past the band is not what beat CSR), and at least one
//! native compaction of the last seven days came while the compactor was not Off.
//!
//! A second warning has its own gate: Claude Code's auto-compact is off (`autoCompactEnabled:
//! false` or `DISABLE_AUTO_COMPACT`) while CSR's setting is `auto`. No window is in force then, so
//! the two warnings cannot both hold; the window warning is still tried first. CSR acts only at
//! turn ends, so one long turn can pass the ceiling (305k) with nothing to stop it.
//!
//! One slot a day: the first session to ask holds it for 24 hours; the pane shows the notice for
//! `PANE_LIFE` and the SessionStart recap carries one clause, both inside that session.
//! `CSR_NO_NATIVE_WARN=1` turns it off.

use super::{
    app::{
        compactor::rules::{native_off, native_window_of, Setting, NATIVE_UNDER},
        state::BAND_HIGH,
    },
    paths::{read_json, Paths},
    private,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, path::Path};

/// How far back a native win counts.
pub const WEEK: f64 = 7. * 86400.;
/// One warning per this long, across sessions.
pub const DAY: f64 = 86400.;
/// How long the pane's notice stays up once it is shown.
pub const PANE_LIFE: f64 = 300.;
const LEDGER: &str = "native-wins.jsonl";
const STATE: &str = "native-warn.json";
/// The ledger keeps this many lines at most.
const LEDGER_LINES: usize = 200;
/// A ledger or state file past this is not read.
const FILE_MAX: u64 = 512 * 1024;

/// Whether `CSR_NO_NATIVE_WARN` holds a "yes".
pub fn killed(value: Option<&str>) -> bool {
    value.is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Whether the kill switch is set in this process.
pub fn disabled() -> bool {
    killed(std::env::var("CSR_NO_NATIVE_WARN").ok().as_deref())
}

/// One compaction Claude Code started on its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Win {
    pub at: f64,
    #[serde(default)]
    pub sid: String,
    /// The compactor's setting then: `off`, `suggest` or `auto`.
    #[serde(default)]
    pub compactor: String,
}

/// Where the window in force comes from, which decides what to tell the person to remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Settings,
    Env,
}

/// The source of a window `native_window_of` found: the environment wins when it parses.
pub fn source_of(env_window: Option<&str>) -> Source {
    if env_window
        .and_then(|t| t.trim().parse::<f64>().ok())
        .is_some()
    {
        Source::Env
    } else {
        Source::Settings
    }
}

/// Which warning it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Claude Code's own auto-compact window beat CSR.
    Window,
    /// Claude Code's auto-compact is off and CSR's is on.
    NativeOff,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    pub kind: Kind,
    /// The window and the count are for `Kind::Window`; `NativeOff` leaves them 0.
    pub window: f64,
    pub wins: usize,
    /// For `Kind::Window`, where the window comes from. For `NativeOff`, whether
    /// `CLAUDE_CODE_AUTO_COMPACT_WINDOW` is set, which makes the settings window dead.
    pub source: Source,
    /// `NativeOff` only: `DISABLE_AUTO_COMPACT` holds Claude's auto-compact off, so a settings
    /// key cannot turn it back on.
    pub off_by_env: bool,
}

/// The line of `Kind::NativeOff`. The backstop is the ceiling (305k) and the window that puts
/// Claude Code's own auto-compact there (305k and `NATIVE_UNDER` more). Four forms, from two
/// facts:
///  - `off_by_env`: `DISABLE_AUTO_COMPACT` holds it off, so the advice is to unset it. A
///    settings key would do nothing.
///  - `window_env`: `CLAUDE_CODE_AUTO_COMPACT_WINDOW` is set, so the settings window has no
///    effect and the advice names the variable.
pub fn native_off_line(off_by_env: bool, window_env: bool) -> String {
    let window = if window_env {
        "CLAUDE_CODE_AUTO_COMPACT_WINDOW=338000"
    } else {
        "autoCompactWindow 338000"
    };
    let (state, fix) = if off_by_env {
        (
            " by DISABLE_AUTO_COMPACT",
            format!("unset it, set autoCompactEnabled true and {window}"),
        )
    } else {
        ("", format!("set autoCompactEnabled true and {window}"))
    };
    format!(
        "Claude's auto-compact is off{state}. A long turn can pass 305k. For a backstop, {fix}."
    )
}

/// All four forms of the `NativeOff` line.
pub fn native_off_lines() -> [String; 4] {
    [
        native_off_line(false, false),
        native_off_line(false, true),
        native_off_line(true, false),
        native_off_line(true, true),
    ]
}

impl Warning {
    /// The warning that Claude Code's auto-compact is off while CSR's is on. `off_by_env`: the
    /// off state comes from `DISABLE_AUTO_COMPACT`. `source`: `Source::Env` when
    /// `CLAUDE_CODE_AUTO_COMPACT_WINDOW` is set.
    pub fn native_off(off_by_env: bool, source: Source) -> Self {
        Self {
            kind: Kind::NativeOff,
            window: 0.,
            wins: 0,
            source,
            off_by_env,
        }
    }

    /// The one line, in STE-100.
    pub fn line(&self) -> String {
        if self.kind == Kind::NativeOff {
            return native_off_line(self.off_by_env, self.source == Source::Env);
        }
        let k = (self.window / 1000.).round() as u64;
        let fix = match self.source {
            Source::Settings => "Remove autoCompactWindow from settings.json",
            Source::Env => "Unset CLAUDE_CODE_AUTO_COMPACT_WINDOW",
        };
        format!(
            "Claude's {k}k auto-compact window beat CSR {}\u{d7} this week. {fix} to let CSR lead.",
            self.wins
        )
    }
}

/// The gate. None unless a window is in force, it sits at or below the band's high edge once the
/// native buffer is taken off, and a native compaction of the last week came while the compactor
/// was not Off.
pub fn warning(window: Option<f64>, source: Source, wins: &[Win], now: f64) -> Option<Warning> {
    let window = window.filter(|w| *w > 0.)?;
    if window - NATIVE_UNDER > BAND_HIGH {
        return None;
    }
    let n = wins
        .iter()
        .filter(|w| w.compactor != "off" && now - WEEK <= w.at && w.at <= now + 60.)
        .count();
    (n > 0).then_some(Warning {
        kind: Kind::Window,
        window,
        wins: n,
        source,
        off_by_env: false,
    })
}

/// The wins in the ledger; none when it is missing, large or unreadable.
pub fn load_wins(paths: &Paths) -> Vec<Win> {
    let path = paths.keep.join(LEDGER);
    if fs::metadata(&path).map_or(true, |m| m.len() > FILE_MAX) {
        return vec![];
    }
    fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Win>(line).ok())
        .collect()
}

/// Keep one native compaction in the ledger, dropping lines older than a week and capping the
/// file. Called from the `marker` hook, so it never fails: an error is nothing.
pub fn record_win(paths: &Paths, win: &Win) {
    let keep = |w: &Win| win.at - WEEK <= w.at;
    let mut wins: Vec<Win> = load_wins(paths).into_iter().filter(keep).collect();
    wins.push(win.clone());
    let from = wins.len().saturating_sub(LEDGER_LINES);
    let text: String = wins[from..]
        .iter()
        .filter_map(|w| serde_json::to_string(w).ok())
        .map(|line| line + "\n")
        .collect();
    let _ = private::write_atomic(&paths.keep.join(LEDGER), &text, &paths.keep);
}

/// Whether CSR's own auto-compact setting is `auto`: the `autoCompact` option of the
/// csr-companion plugin in settings.json, under any marketplace suffix, as `/config` shows it.
/// A missing option is `suggest`.
pub fn csr_is_auto(settings: &Value) -> bool {
    settings["pluginConfigs"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(name, c)| {
            name.split('@').next() == Some("csr-companion")
                && Setting::of(&c["options"]["autoCompact"]) == Setting::Auto
        })
}

/// The off-state gate: Claude Code's auto-compact is off and CSR's setting is `auto`.
pub fn native_off_warning(
    settings: &Value,
    env_window: Option<&str>,
    disabled_native: bool,
) -> Option<Warning> {
    (native_off(settings, disabled_native) && csr_is_auto(settings))
        .then(|| Warning::native_off(disabled_native, source_of(env_window)))
}

/// The warning the surfaces show: the window warning when it holds, else the off-state one.
/// `settings` is settings.json.
pub fn evaluate(
    paths: &Paths,
    settings: &Value,
    env_window: Option<&str>,
    disabled_native: bool,
    now: f64,
) -> Option<Warning> {
    native_window_of(settings, env_window, disabled_native)
        .and_then(|window| warning(Some(window), source_of(env_window), &load_wins(paths), now))
        .or_else(|| native_off_warning(settings, env_window, disabled_native))
}

/// `evaluate` from this process's own settings.json and environment.
pub fn evaluate_here(paths: &Paths, now: f64) -> Option<Warning> {
    if disabled() {
        return None;
    }
    let settings = read_json(&paths.home.join(".claude/settings.json"));
    let env = std::env::var("CLAUDE_CODE_AUTO_COMPACT_WINDOW").ok();
    evaluate(
        paths,
        &settings,
        env.as_deref(),
        std::env::var_os("DISABLE_AUTO_COMPACT").is_some(),
        now,
    )
}

// ---------------------------------------------------------------- the daily slot

#[derive(Default, Serialize, Deserialize)]
struct State {
    claimed_at: f64,
    sid: String,
    /// When the pane first showed the notice in the claiming session.
    pane_at: Option<f64>,
    /// Whether the claiming session's recap carried the clause.
    recap: bool,
}

fn load_state(paths: &Paths) -> State {
    let path = paths.keep.join(STATE);
    if fs::metadata(&path).map_or(true, |m| m.len() > FILE_MAX) {
        return State::default();
    }
    serde_json::from_value(read_json(&path)).unwrap_or_default()
}

fn save_state(paths: &Paths, state: &State) {
    if let Ok(text) = serde_json::to_string(state) {
        let _ = private::write_atomic(&paths.keep.join(STATE), &text, &paths.keep);
    }
}

/// Whether another session holds today's slot.
fn held_by_other(state: &State, sid: &str, now: f64) -> bool {
    state.sid != sid
        && state.claimed_at > 0.
        && now - state.claimed_at < DAY
        && state.claimed_at <= now + 60.
}

/// What the pane may do for session `sid`.
#[derive(Debug, PartialEq)]
pub enum PaneSlot {
    /// Not this session's, or already shown and gone.
    No,
    /// This session may show it now: call `pane_shown`.
    Fresh,
    /// Shown, still up until this time.
    Live { until: f64 },
}

pub fn pane_slot(paths: &Paths, sid: &str, now: f64) -> PaneSlot {
    let state = load_state(paths);
    if held_by_other(&state, sid, now) {
        return PaneSlot::No;
    }
    match state.pane_at {
        Some(at) if state.sid == sid && now - state.claimed_at < DAY => {
            if now - at < PANE_LIFE {
                PaneSlot::Live {
                    until: at + PANE_LIFE,
                }
            } else {
                PaneSlot::No
            }
        }
        _ => PaneSlot::Fresh,
    }
}

/// The pane showed the notice in `sid` at `now`.
pub fn pane_shown(paths: &Paths, sid: &str, now: f64) {
    let mut state = load_state(paths);
    if state.sid != sid || now - state.claimed_at >= DAY {
        state = State {
            claimed_at: now,
            sid: sid.to_string(),
            ..State::default()
        };
    }
    state.pane_at = Some(now);
    save_state(paths, &state);
}

/// Whether the recap of session `sid` may carry the clause.
pub fn recap_slot(paths: &Paths, sid: &str, now: f64) -> bool {
    let state = load_state(paths);
    !held_by_other(&state, sid, now)
        && !(state.sid == sid && state.recap && now - state.claimed_at < DAY)
}

/// The recap of `sid` carried the clause.
pub fn recap_shown(paths: &Paths, sid: &str, now: f64) {
    let mut state = load_state(paths);
    if state.sid != sid || now - state.claimed_at >= DAY {
        state = State {
            claimed_at: now,
            sid: sid.to_string(),
            ..State::default()
        };
    }
    state.recap = true;
    save_state(paths, &state);
}

/// The clause for the SessionStart recap of `sid`: the line, when the gate passes and the slot is
/// this session's. Call `recap_shown` once the clause is in the paragraph.
pub fn recap_line(paths: &Paths, sid: &str, now: f64) -> Option<String> {
    let warning = evaluate_here(paths, now)?;
    recap_line_of(paths, sid, now, warning)
}

fn recap_line_of(paths: &Paths, sid: &str, now: f64, warning: Warning) -> Option<String> {
    if sid.is_empty() {
        return None;
    }
    recap_slot(paths, sid, now).then(|| warning.line())
}

/// Used by tests and tools that need the folder to exist.
pub fn ledger_path(keep: &Path) -> std::path::PathBuf {
    keep.join(LEDGER)
}
