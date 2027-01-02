//! Setup subcommand — one-shot system initialization.
//!
//! `csr-engine setup [--anthropic-key=sk-ant-...]`
//!
//! Performs all setup steps:
//! 1. Creates DB
//! 2. Discovers + imports all conversations
//! 3. Runs heuristic enrichment
//! 4. Registers as MCP server (claude mcp add, and codex mcp add when Codex is installed)
//! 5. Installs hooks
//! 6. Optionally saves Anthropic API key
//! 7. Prints summary
//!
//! After those steps succeed, setup installs the csr-companion plugin. The binary writes it as
//! a local marketplace under `~/.claude-self-reflect/csr-companion/marketplace` and Claude
//! Code's own plugin CLI installs it from there (`install_relay`, also `csr-engine companion
//! plugin install`), so the plugin's version is always the engine's. `--no-companion` skips
//! it. A failure there is reported with the one command that retries it and never fails setup.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::companion::relay::emit::{self, VIEW_LINES};
use crate::engine::Engine;
use crate::import;

#[path = "setup_busy.rs"]
mod busy;
#[path = "setup_codex.rs"]
mod codex_import;
#[path = "setup_hosts.rs"]
mod hosts;
#[path = "setup_install.rs"]
pub(crate) mod install;
pub use hosts::{codex_only, SetupArgs};
use hosts::{mcp_launch_args, ClaudeRegistration, CLAUDE_P_NOTICE};

#[path = "setup_flow.rs"]
mod flow;
pub use flow::handle;

/// Data-dir folders Self-Reflect can rebuild or re-download: the search index, the downloaded
/// embedding models and a cache. Setup asks Time Machine to skip exactly these. The database
/// (`csr-engine.db`, `-wal`, `-shm`) and `mirror/` are not here and must never be: the mirror is
/// the only copy of transcripts Claude Code has deleted, and the database holds your verdicts
/// and notes.
const TM_SKIP_DIRS: [&str; 3] = ["index-v3", "models", "cache"];

/// The skipped folders setup creates when they are missing, so the exclusion is already on the
/// folder before the first index or model write lands in it. `cache` is not created: nothing in
/// the engine writes there today, so an empty one would only be clutter. An empty `index-v3` is
/// read as "no index yet", the same as a missing one.
const TM_CREATE_FIRST: [&str; 2] = ["index-v3", "models"];

const TMUTIL_TIMEOUT: Duration = Duration::from_secs(10);

/// `CSR_NO_TM_EXCLUDE=1` (or `true`) is the opt-out.
fn tm_exclude_opted_out() -> bool {
    std::env::var("CSR_NO_TM_EXCLUDE").is_ok_and(|v| matches!(v.trim(), "1" | "true"))
}

/// Run `tmutil <args>`; the stdout on success, or one line saying what failed.
fn real_tmutil(args: &[&str]) -> std::result::Result<String, String> {
    let sub = args.first().copied().unwrap_or("").to_owned();
    let owned: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let (tx, rx) = std::sync::mpsc::channel();
    // `Builder::spawn`, not `thread::spawn`: a refused thread is an error to report, never a panic.
    std::thread::Builder::new()
        .name("tmutil".to_owned())
        .spawn(move || {
            let _ = tx.send(
                Command::new("tmutil")
                    .args(&owned)
                    .stdin(Stdio::null())
                    .output(),
            );
        })
        .map_err(|e| format!("could not start `tmutil {sub}`: {e}"))?;
    match rx.recv_timeout(TMUTIL_TIMEOUT) {
        Err(_) => Err(format!(
            "`tmutil {sub}` did not finish within {} s",
            TMUTIL_TIMEOUT.as_secs()
        )),
        Ok(Err(e)) => Err(format!("could not run tmutil: {e}")),
        Ok(Ok(out)) if out.status.success() => {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        Ok(Ok(out)) => {
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            let said = if said.trim().is_empty() {
                String::from_utf8_lossy(&out.stdout).into_owned()
            } else {
                said
            };
            let said = said
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no detail");
            Err(format!(
                "`tmutil {sub}` failed: {}",
                said.trim().chars().take(200).collect::<String>()
            ))
        }
    }
}

/// Ask Time Machine to skip the rebuildable folders under `csr_dir`; the lines setup prints.
///
/// `tmutil addexclusion <path>` without `-p` is the sticky form: it sets a flag on the folder
/// itself, needs no sudo, and follows the folder if the data dir is moved. Already-excluded
/// folders are left alone, so a second setup run changes nothing. This never fails setup: a
/// missing or erroring `tmutil` costs one line, and the folders simply stay in backups.
///
/// `macos` and `opted_out` are parameters, and `tmutil` is a closure, so tests drive every path
/// without the real tool.
fn time_machine_exclusion(
    csr_dir: &Path,
    macos: bool,
    opted_out: bool,
    tmutil: &mut dyn FnMut(&[&str]) -> std::result::Result<String, String>,
) -> String {
    if !macos {
        return String::new();
    }
    if opted_out {
        return "  Time Machine exclusion skipped (CSR_NO_TM_EXCLUDE is set).\n".to_owned();
    }
    for name in TM_CREATE_FIRST {
        // Best effort: a folder that cannot be made is skipped below, not reported.
        let _ = std::fs::create_dir_all(csr_dir.join(name));
    }

    let (mut added, mut already) = (Vec::new(), Vec::new());
    let mut failure = None;
    for name in TM_SKIP_DIRS {
        let path = csr_dir.join(name);
        // A real folder only: a symlink would get the flag, not the folder it points to.
        if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let shown = path.to_string_lossy().into_owned();
        let step = tmutil(&["isexcluded", &shown]).and_then(|said| {
            if said.contains("[Excluded]") {
                Ok(true)
            } else {
                tmutil(&["addexclusion", &shown]).map(|_| false)
            }
        });
        match step {
            Ok(true) => already.push(name),
            Ok(false) => added.push(name),
            Err(why) => {
                failure = Some((name, why));
                break;
            }
        }
    }

    let mut text = String::new();
    if !added.is_empty() {
        text.push_str(&format!(
            "  Time Machine now skips {} (Self-Reflect can rebuild them). The database and mirror stay in your backups.\n",
            added.join(", ")
        ));
    }
    if !already.is_empty() {
        text.push_str(&format!(
            "  Time Machine already skips {}.\n",
            already.join(", ")
        ));
    }
    if let Some((name, why)) = failure {
        text.push_str(&format!(
            "  Time Machine: could not mark {name} as skipped ({why}). Setup continues; it stays in backups.\n"
        ));
    }
    text
}

fn time_machine_step(csr_dir: &Path) -> String {
    time_machine_exclusion(
        csr_dir,
        cfg!(target_os = "macos"),
        tm_exclude_opted_out(),
        &mut real_tmutil,
    )
}

/// Hard stop for each `claude plugin` call. Only that child is killed.
const COMPANION_TIMEOUT: Duration = Duration::from_secs(120);

/// What `claude plugin` reports about the installed plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionInfo {
    pub plugin: String,
    pub version: String,
    pub marketplace: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompanionOutcome {
    Installed(CompanionInfo),
    AlreadyInstalled(CompanionInfo),
    Failed { reason: String },
}

/// Captured result of one `claude` call.
struct ClaudeRun {
    success: bool,
    stdout: String,
    stderr: String,
}

/// Run `claude <args>` with stdin closed, output captured and a hard timeout.
/// On timeout only the child we spawned is killed (and reaped); a grandchild that
/// keeps the pipes open is left alone and its output abandoned.
fn run_with_timeout(claude: &Path, args: &[&str], timeout: Duration) -> Result<ClaudeRun, String> {
    // "claude plugin list", "codex mcp get": the program's name and the first two args.
    let program = claude
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| claude.display().to_string());
    let shown = std::iter::once(program.as_str())
        .chain(args.iter().take(2).copied())
        .collect::<Vec<_>>()
        .join(" ");
    let mut child = Command::new(claude)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run `{}`: {e}", claude.display()))?;

    fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            let _ = tx.send(buf);
        });
        rx
    }
    let out_rx = drain(child.stdout.take());
    let err_rx = drain(child.stderr.take());

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "`{shown}` did not finish within {} s and was stopped",
                    timeout.as_secs_f32().round()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("could not wait for `{shown}`: {e}"));
            }
        }
    };

    let grace = Duration::from_secs(2);
    let stdout = out_rx.recv_timeout(grace).unwrap_or_default();
    let stderr = err_rx.recv_timeout(grace).unwrap_or_default();
    Ok(ClaudeRun {
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// The first JSON value in `text`: the whole text if it parses (`plugin list
/// --json` pretty-prints an array), else the first line that does.
fn first_json(
    text: &str,
    accept: impl Fn(&serde_json::Value) -> bool,
) -> Option<serde_json::Value> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text.trim()) {
        if accept(&v) {
            return Some(v);
        }
    }
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l.trim()).ok())
        .find(|v| accept(v))
}

/// `csr-companion@claude-self-reflect` -> ("csr-companion", "claude-self-reflect").
fn split_plugin_id(id: &str) -> (String, String) {
    match id.split_once('@') {
        Some((p, m)) => (p.to_string(), m.to_string()),
        None => (id.to_string(), "unknown".to_string()),
    }
}

fn info_from(entry: &serde_json::Value) -> Option<CompanionInfo> {
    let id = entry
        .get("id")
        .or_else(|| entry.get("pluginId"))
        .or_else(|| entry.get("plugin"))?
        .as_str()?;
    let (plugin, marketplace) = split_plugin_id(id);
    let text = |key: &str| entry.get(key).and_then(|v| v.as_str()).map(str::to_string);
    Some(CompanionInfo {
        plugin,
        version: text("version").unwrap_or_else(|| "unknown".to_string()),
        marketplace,
        scope: text("scope").unwrap_or_else(|| "unknown".to_string()),
    })
}

// ── the companion plugin: written by this binary, installed from a local marketplace ──

/// The plugin id Claude Code lists: `csr-companion@claude-self-reflect`.
fn relay_plugin_id() -> String {
    format!("{}@{}", emit::PLUGIN_NAME, emit::MARKETPLACE_NAME)
}

/// What `companion plugin install` and `setup` did, step by step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayReport {
    pub outcome: CompanionOutcome,
    /// The marketplace registration or the plugin changed, so open Claude Code sessions
    /// need `/reload-plugins`.
    pub changed: bool,
    /// One line per step that ran, in order.
    pub steps: Vec<String>,
}

pub const RELOAD_LINE: &str = "run /reload-plugins in open Claude Code sessions";

/// Where the marketplace Claude Code knows as `claude-self-reflect` stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MarketState {
    Absent,
    Here,
    /// Registered with another source: a GitHub repo, or some other folder.
    Elsewhere(String),
}

fn same_folder(a: &str, b: &Path) -> bool {
    let a = Path::new(a);
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Read `claude plugin marketplace list --json`.
fn market_state(list: &serde_json::Value, dir: &Path) -> MarketState {
    let Some(entry) = list
        .as_array()
        .and_then(|l| l.iter().find(|e| e["name"] == emit::MARKETPLACE_NAME))
    else {
        return MarketState::Absent;
    };
    let text = |key: &str| entry.get(key).and_then(|v| v.as_str());
    let path = text("path");
    if text("source") == Some("directory") && path.is_some_and(|p| same_folder(p, dir)) {
        return MarketState::Here;
    }
    let was = [text("source"), text("repo"), text("url"), path]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    MarketState::Elsewhere(was)
}

/// `claude <args>` that must exit 0. The error names the step and the first line of detail.
fn run_ok(
    claude: &Path,
    args: &[&str],
    timeout: Duration,
    what: &str,
) -> Result<ClaudeRun, String> {
    let run = run_with_timeout(claude, args, timeout)?;
    if run.success {
        return Ok(run);
    }
    let detail = first_json(&run.stdout, |v| v.is_object())
        .and_then(|v| {
            v.get("message")
                .and_then(|m| m.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| run.stderr.trim().to_string());
    Err(format!(
        "`claude plugin {what}` failed: {}",
        one_line(&detail)
    ))
}

/// `run_ok`, and a `--json` result that says `outcome: ok`.
fn run_outcome_ok(
    claude: &Path,
    args: &[&str],
    timeout: Duration,
    what: &str,
) -> Result<ClaudeRun, String> {
    let run = run_ok(claude, args, timeout, what)?;
    let Some(result) = first_json(&run.stdout, |v| v.is_object()) else {
        return Err(format!("`claude plugin {what}` returned no JSON result"));
    };
    if result.get("outcome").and_then(|o| o.as_str()) != Some("ok") {
        let message = result
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("outcome was not ok");
        return Err(format!(
            "`claude plugin {what}` did not succeed: {}",
            one_line(message)
        ));
    }
    Ok(run)
}

/// `claude plugin list --json` as entries.
fn list_plugins(claude: &Path, timeout: Duration) -> Result<Vec<serde_json::Value>, String> {
    let run = run_ok(claude, &["plugin", "list", "--json"], timeout, "list")?;
    first_json(&run.stdout, |v| v.is_array())
        .and_then(|v| v.as_array().cloned())
        .ok_or_else(|| "`claude plugin list` returned no JSON list".to_string())
}

fn relay_entry(list: &[serde_json::Value]) -> Option<&serde_json::Value> {
    let id = relay_plugin_id();
    list.iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id.as_str()))
}

/// The cache holds this engine's version and the `register.js` this engine emits. A moved
/// binary changes `register.js` without a version bump, so the text counts as well.
fn relay_is_current(entry: &serde_json::Value, relay: &str) -> bool {
    let text = |key: &str| entry.get(key).and_then(|v| v.as_str());
    text("version") == Some(env!("CARGO_PKG_VERSION"))
        && text("installPath").is_some_and(|dir| {
            std::fs::read_to_string(Path::new(dir).join("hooks/register.js"))
                .is_ok_and(|cached| cached == relay)
        })
}

/// The options the user set on the plugin, as `(key, value)`. Removing a marketplace or
/// uninstalling a plugin deletes them, so they are read first and given back at install.
/// A read that fails, times out or prints no JSON object is an error, never an empty list:
/// an empty list would reinstall the plugin with the defaults over the user's choices. A
/// successful read of a plugin with nothing set is an empty list.
fn configured_options(claude: &Path, timeout: Duration) -> Result<Vec<(String, String)>, String> {
    let id = relay_plugin_id();
    let args = ["plugin", "configure", id.as_str(), "--json"];
    let run = run_ok(claude, &args, timeout, "configure")?;
    let info = first_json(&run.stdout, |v| v.is_object())
        .ok_or_else(|| "`claude plugin configure` returned no JSON result".to_string())?;
    Ok(info["configured"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|key| {
            let key = key.as_str()?;
            Some((key.to_string(), info["inputs"][key].as_str()?.to_string()))
        })
        .collect())
}

/// What the user had on the plugin before a step that deletes it: the options, and whether
/// it was switched on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    options: Vec<(String, String)>,
    enabled: bool,
}

impl Default for Snapshot {
    /// A plugin that was never there: no options, enabled (what an install gives).
    fn default() -> Self {
        Snapshot {
            options: Vec::new(),
            enabled: true,
        }
    }
}

/// Where a snapshot waits while the plugin is gone: it survives a migration that fails
/// half-way, so the rerun installs with the user's options and enabled state.
fn pending_snapshot_path(home: &Path) -> std::path::PathBuf {
    crate::companion::paths::Paths::new(home.to_path_buf())
        .keep
        .join("plugin-migration.json")
}

fn save_snapshot(home: &Path, snapshot: &Snapshot) -> Result<(), String> {
    let path = pending_snapshot_path(home);
    let options: Vec<[&str; 2]> = snapshot
        .options
        .iter()
        .map(|(k, v)| [k.as_str(), v.as_str()])
        .collect();
    let text = serde_json::json!({"options": options, "enabled": snapshot.enabled}).to_string();
    let root = path.parent().unwrap_or(home).to_path_buf();
    crate::companion::private::write_atomic(&path, &text, &root).map_err(|e| {
        format!(
            "could not save the plugin options to {}: {e}",
            path.display()
        )
    })
}

/// The snapshot a failed migration left. No file is `Ok(None)`. A file that cannot be read,
/// is not JSON or has a malformed `options` list is an error naming it: reading it as "no
/// snapshot" would install with the defaults and then delete the user's saved choices.
fn load_snapshot(home: &Path) -> Result<Option<Snapshot>, String> {
    let path = pending_snapshot_path(home);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unreadable_snapshot(&path, &e.to_string())),
    };
    let bad = |why: &str| unreadable_snapshot(&path, why);
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| bad(&e.to_string()))?;
    let options = value["options"]
        .as_array()
        .ok_or_else(|| bad("`options` is not a list"))?
        .iter()
        .map(|pair| Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string())))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| bad("`options` holds an entry that is not a [key, value] pair"))?;
    let enabled = match &value["enabled"] {
        serde_json::Value::Null => true,
        serde_json::Value::Bool(b) => *b,
        _ => return Err(bad("`enabled` is not true or false")),
    };
    Ok(Some(Snapshot { options, enabled }))
}

fn unreadable_snapshot(path: &Path, why: &str) -> String {
    format!(
        "the saved plugin options in {} cannot be read ({}); fix the file or delete it, then \
         run `csr-engine companion plugin install` again",
        path.display(),
        one_line(why)
    )
}

fn clear_snapshot(home: &Path) {
    let _ = std::fs::remove_file(pending_snapshot_path(home));
}

/// Read the options and the enabled state of the installed plugin `entry`, and save them
/// where a rerun finds them, before the caller deletes the plugin. Any failure stops the
/// caller: nothing has been removed yet, and the error says how to retry.
fn snapshot_plugin(
    claude: &Path,
    home: &Path,
    entry: &serde_json::Value,
    timeout: Duration,
) -> Result<Snapshot, String> {
    let retry = "nothing was removed; run `csr-engine companion plugin install` to retry";
    let options = configured_options(claude, timeout)
        .map_err(|e| format!("could not read the plugin's options ({e}); {retry}"))?;
    let snapshot = Snapshot {
        options,
        enabled: relay_enabled(Some(entry)),
    };
    save_snapshot(home, &snapshot).map_err(|e| format!("{e}; {retry}"))?;
    Ok(snapshot)
}

/// `claude plugin install` with the saved options. An install enables the plugin, so one
/// the user had switched off (`enabled == false`) is disabled again.
fn install_relay_plugin(
    claude: &Path,
    options: &[(String, String)],
    enabled: bool,
    timeout: Duration,
) -> Result<(), String> {
    let id = relay_plugin_id();
    let pairs: Vec<String> = options.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mut args = vec!["plugin", "install", id.as_str(), "--json"];
    for pair in &pairs {
        args.extend(["--config", pair.as_str()]);
    }
    run_outcome_ok(claude, &args, timeout, "install")?;
    if !enabled {
        disable_relay_plugin(claude, timeout)?;
    }
    Ok(())
}

/// `claude plugin disable`; a failure says how to finish by hand.
fn disable_relay_plugin(claude: &Path, timeout: Duration) -> Result<(), String> {
    let id = relay_plugin_id();
    let disable = ["plugin", "disable", id.as_str(), "--json"];
    run_outcome_ok(claude, &disable, timeout, "disable").map_err(|e| {
        format!("{e}; the plugin is installed and enabled, run `claude plugin disable {id}`")
    })?;
    Ok(())
}

/// Is the plugin listed as switched on? Unknown counts as on.
fn relay_enabled(entry: Option<&serde_json::Value>) -> bool {
    entry.and_then(|e| e["enabled"].as_bool()).unwrap_or(true)
}

struct RelayState {
    steps: Vec<String>,
    changed: bool,
    /// The plugin step installed, updated or reinstalled something.
    plugin_changed: bool,
}

fn relay_steps(
    claude: &Path,
    home: &Path,
    engine: &Path,
    timeout: Duration,
    st: &mut RelayState,
) -> Result<CompanionInfo, String> {
    // a. the marketplace, written from this binary
    let market = emit::write_marketplace(home, Some(engine))
        .map_err(|e| format!("could not write the marketplace: {e:#}"))?;
    st.steps
        .push(format!("marketplace written: {}", market.dir.display()));
    let dir = market
        .dir
        .to_str()
        .ok_or_else(|| "the marketplace folder is not UTF-8".to_string())?;

    // b. the registration
    let run = run_ok(
        claude,
        &["plugin", "marketplace", "list", "--json"],
        timeout,
        "marketplace list",
    )?;
    let list = first_json(&run.stdout, |v| v.is_array())
        .ok_or_else(|| "`claude plugin marketplace list` returned no JSON list".to_string())?;
    let add = ["plugin", "marketplace", "add", dir];
    match market_state(&list, &market.dir) {
        MarketState::Here => st.steps.push("marketplace already registered".into()),
        MarketState::Absent => {
            run_ok(claude, &add, timeout, "marketplace add")?;
            st.changed = true;
            st.steps.push("marketplace registered".into());
        }
        MarketState::Elsewhere(was) => {
            // `add` over the same name repoints it and keeps the plugin and its options.
            // Older Claude Code may refuse; then remove, add and give the options back.
            if let Err(refused) = run_ok(claude, &add, timeout, "marketplace add") {
                // Removing the marketplace uninstalls the plugin and drops its options, so
                // they are read and saved first. A plugin that is not installed has none.
                let listed = list_plugins(claude, timeout)?;
                if let Some(entry) = relay_entry(&listed) {
                    snapshot_plugin(claude, home, entry, timeout)
                        .map_err(|e| format!("{refused}; {e}"))?;
                }
                st.changed = true;
                let remove = ["plugin", "marketplace", "remove", emit::MARKETPLACE_NAME];
                run_ok(claude, &remove, timeout, "marketplace remove")
                    .map_err(|e| format!("{refused}; {e}"))?;
                run_ok(claude, &add, timeout, "marketplace add")?;
            }
            st.changed = true;
            st.steps
                .push(format!("marketplace moved here (was: {was})"));
        }
    }

    // c. the plugin
    let id = relay_plugin_id();
    let version = env!("CARGO_PKG_VERSION");
    // A migration that failed half-way left the user's options here. A file that cannot be
    // read stops the step before anything is installed or deleted.
    let pending = load_snapshot(home)?;
    let listed = list_plugins(claude, timeout)?;
    match relay_entry(&listed) {
        None => {
            let Snapshot { options, enabled } = pending.clone().unwrap_or_default();
            install_relay_plugin(claude, &options, enabled, timeout)?;
            st.changed = true;
            st.plugin_changed = true;
            st.steps.push(format!("plugin installed: {version}"));
        }
        Some(entry) if relay_is_current(entry, &market.relay) => {
            st.steps.push(format!("plugin already current: {version}"));
        }
        Some(entry) => {
            let was = entry["version"].as_str().unwrap_or("unknown").to_string();
            let update = ["plugin", "update", id.as_str(), "--json"];
            run_outcome_ok(claude, &update, timeout, "update")?;
            st.changed = true;
            st.plugin_changed = true;
            let refreshed = list_plugins(claude, timeout)?;
            if relay_entry(&refreshed).is_some_and(|e| relay_is_current(e, &market.relay)) {
                st.steps.push(format!("plugin updated: {was} -> {version}"));
            } else {
                // The update kept the old cache. Uninstall and install put the new one in.
                let Snapshot { options, enabled } = snapshot_plugin(claude, home, entry, timeout)?;
                let uninstall = ["plugin", "uninstall", id.as_str(), "--keep-data", "--json"];
                run_outcome_ok(claude, &uninstall, timeout, "uninstall")?;
                install_relay_plugin(claude, &options, enabled, timeout)?;
                st.steps
                    .push(format!("plugin reinstalled: {was} -> {version}"));
            }
        }
    }

    let mut listed = list_plugins(claude, timeout)?;
    let after = || format!("`claude plugin list` does not show {id} after the install");
    let entry = relay_entry(&listed).ok_or_else(after)?;
    if !relay_is_current(entry, &market.relay) {
        return Err(format!(
            "{id} is installed but its cache is not this engine's plugin; \
             run `claude plugin uninstall {id}` and then this again"
        ));
    }
    // A migration that failed after its install but before the disable left the plugin
    // current and enabled, with the user's "off" still in the file. The saved options need
    // no such step: the install that ran with `--config` applied them.
    if pending.is_some_and(|s| !s.enabled) && relay_enabled(Some(entry)) {
        disable_relay_plugin(claude, timeout)?;
        st.changed = true;
        st.plugin_changed = true;
        st.steps
            .push("plugin disabled again (as it was before)".into());
        listed = list_plugins(claude, timeout)?;
        if relay_entry(&listed).is_none_or(|e| relay_enabled(Some(e))) {
            return Err(format!(
                "`claude plugin disable` ran but {id} is still listed as enabled; \
                 run `claude plugin disable {id}`"
            ));
        }
    }
    let entry = relay_entry(&listed).ok_or_else(after)?;
    // The install is confirmed: the saved state has done its job.
    clear_snapshot(home);
    info_from(entry).ok_or_else(|| "`claude plugin list` named no plugin".to_string())
}

/// Write the local marketplace and install the plugin from it through Claude Code's plugin
/// CLI. `engine` is the binary the relay will start. Never panics and never returns an
/// error: a failure is a `Failed` outcome with the steps that ran before it.
pub fn install_relay(claude: &Path, home: &Path, engine: &Path, timeout: Duration) -> RelayReport {
    let mut st = RelayState {
        steps: Vec::new(),
        changed: false,
        plugin_changed: false,
    };
    let outcome = match relay_steps(claude, home, engine, timeout, &mut st) {
        Ok(info) if st.plugin_changed => CompanionOutcome::Installed(info),
        Ok(info) => CompanionOutcome::AlreadyInstalled(info),
        Err(reason) => CompanionOutcome::Failed { reason },
    };
    RelayReport {
        outcome,
        changed: st.changed,
        steps: st.steps,
    }
}

/// The companion step of setup. `enabled == false` (`--no-companion`) makes no `claude`
/// call and writes nothing.
fn companion_step(
    enabled: bool,
    claude: &Path,
    home: &Path,
    engine: &Path,
    timeout: Duration,
) -> Option<RelayReport> {
    if !enabled {
        return None;
    }
    eprintln!("Installing the csr-companion plugin from this binary through `claude plugin`...");
    let report = install_relay(claude, home, engine, timeout);
    for step in &report.steps {
        eprintln!("  {step}");
    }
    Some(report)
}

/// What `csr-engine companion plugin install` prints; the exit code is non-zero on failure.
pub fn relay_install_command() -> i32 {
    let (Some(home), Ok(engine)) = (dirs::home_dir(), std::env::current_exe()) else {
        eprintln!("companion: cannot find the home folder or this binary");
        return 1;
    };
    let report = install_relay(Path::new("claude"), &home, &engine, COMPANION_TIMEOUT);
    for step in &report.steps {
        println!("{step}");
    }
    if report.changed {
        println!("{RELOAD_LINE}");
    }
    if let CompanionOutcome::Failed { reason } = &report.outcome {
        eprintln!("companion: not installed: {reason}");
        return 1;
    }
    0
}

fn one_line(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let line = line.trim();
    if line.is_empty() {
        "no detail from claude".to_string()
    } else {
        line.chars().take(240).collect()
    }
}

fn next_steps_text(companion_text: &str) -> String {
    format!(
        "Next steps:\n  1. Restart Claude Code to activate MCP tools\n  2. Open Claude Code in a project you have worked in; its first line recaps where you left off\n  3. Ask in plain words, e.g. \"what did we work on last week?\"\n\n{companion_text}"
    )
}

/// What a successful setup ends with: the next steps, then the companion's receipt,
/// `/reload-plugins` when something changed, and the one command that retries the install. `None`
/// is `--no-companion`.
fn next_steps(report: Option<&RelayReport>) -> String {
    let retry = "To install it, run: csr-engine companion plugin install\n";
    let companion_text = match report.map(|r| (&r.outcome, r.changed)) {
        Some((CompanionOutcome::Installed(i) | CompanionOutcome::AlreadyInstalled(i), changed)) => {
            let reload = if changed {
                format!("{RELOAD_LINE}\n")
            } else {
                String::new()
            };
            format!(
                "companion: {} {} from {}, scope {}\n{VIEW_LINES}{reload}",
                i.plugin, i.version, i.marketplace, i.scope
            )
        }
        Some((CompanionOutcome::Failed { reason }, changed)) => {
            // A step that failed after something was removed still changed what is loaded.
            let reload = if changed {
                format!("{RELOAD_LINE}\n")
            } else {
                String::new()
            };
            format!("companion: not installed: {reason}\n{retry}{reload}")
        }
        None => format!("companion: skipped (--no-companion)\n{retry}"),
    };
    next_steps_text(&companion_text)
}

#[path = "setup_consent.rs"]
pub(crate) mod consent;

/// The MCP server name we own in Claude Code's user-scope config.
const MCP_SERVER_NAME: &str = "claude-self-reflect";

/// What a failed `claude mcp add` means.
#[derive(Debug, PartialEq, Eq)]
enum AddFailure {
    /// The name is already taken — by an older copy of this binary at a
    /// different absolute path, typically after an npm or install.sh upgrade.
    /// `claude mcp add` has no overwrite flag, so the entry must be removed
    /// before the new command can be registered.
    AlreadyRegistered,
    /// Anything else. Reported, never papered over.
    Fatal,
}

fn classify_add_failure(stderr: &str) -> AddFailure {
    if stderr.to_lowercase().contains("already exists") {
        AddFailure::AlreadyRegistered
    } else {
        AddFailure::Fatal
    }
}

fn mcp_add(binary_str: &str) -> std::io::Result<std::process::Output> {
    std::process::Command::new("claude")
        .args(["mcp", "add", MCP_SERVER_NAME, binary_str, "-s", "user"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
}

fn mcp_remove() -> std::io::Result<std::process::Output> {
    std::process::Command::new("claude")
        .args(["mcp", "remove", MCP_SERVER_NAME, "-s", "user"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
}

/// What happened to the registration that was there before we touched it.
#[derive(Debug, PartialEq, Eq)]
enum PriorEntry {
    /// Nothing of ours is registered, as far as we can tell.
    None,
    /// An entry is still registered under our name, exactly as we found it —
    /// we either never removed it or refused to. `Some` when we could read the
    /// command it points at.
    Intact(Option<String>),
    /// Removed and put back. `exact` is false when only the stdio command and
    /// args could be replayed, so `env` and any other fields are gone.
    Restored {
        command: Option<String>,
        exact: bool,
    },
    /// We removed ours and, by the time we tried again, the name was taken:
    /// something else registered it in between. An entry is present, but it is
    /// not the one we captured.
    Occupied(Option<String>),
    /// Removed, and putting it back failed. The user is unregistered and has to
    /// be told exactly that — plus the snapshot, so they can replay it.
    Lost {
        command: Option<String>,
        snapshot: String,
    },
}

impl PriorEntry {
    /// True when an entry under our name is present right now — in which case
    /// a bare `claude mcp add` would just fail with "already exists" again.
    fn still_registered(&self) -> bool {
        matches!(
            self,
            PriorEntry::Intact(_) | PriorEntry::Restored { .. } | PriorEntry::Occupied(_)
        )
    }
}

/// A registration failure, split into the one-line banner and the explanation.
struct McpFailure {
    summary: String,
    detail: String,
}

/// The message a human gets when we could not register the server.
///
/// The commands are state-specific: an entry that is still present has to be
/// removed before an add can succeed, and telling someone to run an add that
/// will fail with "already exists" is worse than saying nothing. The path is
/// shell-quoted, and what happened to whatever was registered before is always
/// stated — silently deleting a working registration would be worse than not
/// upgrading at all.
fn mcp_registration_error(binary_str: &str, stderr: &str, prior: &PriorEntry) -> McpFailure {
    let quoted = crate::shell::shell_quote(binary_str);

    let mut detail = format!("could not register the MCP server: {}", stderr.trim());
    detail.push_str("\n  Run this yourself, then restart Claude Code:");
    if prior.still_registered() {
        detail.push_str(&format!(
            "\n    claude mcp remove {MCP_SERVER_NAME} -s user"
        ));
    }
    detail.push_str(&format!(
        "\n    claude mcp add {MCP_SERVER_NAME} {quoted} -s user"
    ));

    // "(/old/csr-engine)" when we know what it pointed at, nothing when we do
    // not — an unreadable snapshot or an SSE/HTTP entry has no binary to name.
    let named = |command: &Option<String>| match command {
        Some(c) => format!(" ({c})"),
        None => String::new(),
    };

    let summary = match prior {
        PriorEntry::None => "The MCP server is NOT registered:".to_string(),
        PriorEntry::Intact(old) => {
            detail.push_str("\n  The previous MCP entry was left exactly as it was.");
            format!(
                "The MCP server is still registered to the previous MCP entry{}, not the new one:",
                named(old)
            )
        }
        PriorEntry::Restored { command, exact } => {
            if *exact {
                detail.push_str(&format!(
                    "\n  The previous registration{} was put back unchanged, so Claude Code still works — with the old entry.",
                    named(command)
                ));
            } else {
                detail.push_str(&format!(
                    "\n  The previous registration{} was put back from its command and args only; any env vars it had were not restored.",
                    named(command)
                ));
            }
            format!(
                "The MCP server is still registered to the previous MCP entry{}, not the new one:",
                named(command)
            )
        }
        PriorEntry::Occupied(current) => {
            detail.push_str(&format!(
                "\n  While setup was running, something else registered the name{}. Ours was not restored over it.",
                named(current)
            ));
            format!(
                "The MCP server name is held by another registration{}, not the new one:",
                named(current)
            )
        }
        PriorEntry::Lost { command, snapshot } => {
            detail.push_str(&format!(
                "\n  The previous registration{} was removed and could not be restored. Nothing is registered right now.",
                named(command)
            ));
            detail.push_str(&format!(
                "\n  To put it back exactly as it was:\n    claude mcp add-json {MCP_SERVER_NAME} {} -s user",
                crate::shell::shell_quote(snapshot)
            ));
            "The MCP server is NOT registered:".to_string()
        }
    };

    McpFailure { summary, detail }
}

/// The whole `mcpServers["claude-self-reflect"]` object from Claude's user config.
///
/// Read directly rather than through `claude mcp get` so a broken CLI cannot
/// hide it, and kept whole so a restore can replay `args` and `env` rather than
/// just the command. One non-blocking open, metadata taken from that same
/// handle, and a capped read from it — checking a pathname and then reopening
/// it would let the file grow past the cap or turn into a FIFO in between.
/// Fail-open: any problem yields None, and None means we refuse to remove.
fn current_mcp_entry() -> Option<serde_json::Value> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    const MAX_CONFIG_BYTES: u64 = 32 * 1024 * 1024;

    let path = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(dirs::home_dir)?
        .join(".claude.json");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;

    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_CONFIG_BYTES {
        return None;
    }

    let mut content = String::new();
    file.by_ref()
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut content)
        .ok()?;
    if content.len() as u64 > MAX_CONFIG_BYTES {
        return None;
    }

    let config: serde_json::Value = serde_json::from_str(&content).ok()?;
    config.get("mcpServers")?.get(MCP_SERVER_NAME).cloned()
}

/// The `command` inside a captured entry, for display.
fn entry_command(entry: &serde_json::Value) -> Option<String> {
    entry.get("command")?.as_str().map(|s| s.to_string())
}

fn is_engine_command(command: &str) -> bool {
    Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "csr-engine" | "csr-engine.exe"))
}

fn claude_entry_points_at(entry: &serde_json::Value, binary: &str) -> bool {
    entry.get("type").is_none_or(|kind| kind == "stdio")
        && entry["command"] == binary
        && entry.get("enabled").is_none_or(|enabled| enabled == true)
        && mcp_launch_args(&entry["args"])
}

fn confirm_claude_registration(binary: &str) -> Result<ClaudeRegistration, McpFailure> {
    if current_mcp_entry().is_some_and(|entry| claude_entry_points_at(&entry, binary)) {
        eprintln!("  Claude Code: registered via `claude mcp add` and confirmed");
        Ok(ClaudeRegistration::Verified)
    } else {
        Err(McpFailure {
            summary: "Claude Code MCP registration could not be confirmed.".to_string(),
            detail: format!("Check the user entry with `claude mcp get {MCP_SERVER_NAME}`."),
        })
    }
}

fn claude_entry_can_repoint(entry: &serde_json::Value, command: Option<&str>) -> bool {
    command.is_some_and(|command| {
        is_engine_command(command)
            && claude_entry_points_at(entry, command)
            && entry.as_object().is_some_and(|fields| {
                fields.iter().all(|(key, value)| match key.as_str() {
                    "type" | "command" => true,
                    "enabled" => value == true,
                    "args" => value.is_null() || value.as_array().is_some_and(Vec::is_empty),
                    "env" => {
                        value.is_null() || value.as_object().is_some_and(serde_json::Map::is_empty)
                    }
                    _ => false,
                })
            })
    })
}

/// Register csr-engine as an MCP server with Claude Code.
///
/// An upgrade installs a new binary at a new absolute path while the user-scope
/// registration still names the old one, and `claude mcp add` refuses to
/// overwrite it. Failing quietly there is how setup used to print "Setup
/// Complete" while Claude Code kept launching the binary that was just
/// replaced. So: snapshot the old entry, remove, add once, and put the snapshot
/// back if that fails. Without a snapshot we do not remove at all.
fn register_mcp_server() -> Result<ClaudeRegistration, McpFailure> {
    let binary_path = std::env::current_exe().map_err(|e| {
        mcp_registration_error(
            "csr-engine",
            &format!("cannot determine our own path: {e}"),
            &PriorEntry::None,
        )
    })?;
    let binary_str = binary_path.to_string_lossy().to_string();

    let output = match mcp_add(&binary_str) {
        Ok(output) => output,
        Err(e) => {
            // `claude` could not be spawned at all. There used to be a fallback
            // here that wrote `mcpServers` into ~/.claude/settings.json, which
            // Claude Code does not read for MCP — it reported success while
            // registering nothing.
            return Err(mcp_registration_error(
                &binary_str,
                &format!("could not run `claude`: {e}"),
                &PriorEntry::None,
            ));
        }
    };

    if output.status.success() {
        return confirm_claude_registration(&binary_str);
    }

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if classify_add_failure(&stderr) == AddFailure::Fatal {
        return Err(mcp_registration_error(
            &binary_str,
            &stderr,
            &PriorEntry::None,
        ));
    }

    // "already exists", so there IS an entry. Snapshot it before removing:
    // without a copy we cannot put it back, and removing something we cannot
    // restore is the one outcome worse than not upgrading.
    let Some(previous) = current_mcp_entry() else {
        return Err(mcp_registration_error(
            &binary_str,
            "a registration already exists but the Claude Code user config could not be read, so it was left alone rather than removed",
            &PriorEntry::Intact(None),
        ));
    };
    let previous_command = entry_command(&previous);
    if previous.get("enabled").and_then(serde_json::Value::as_bool) == Some(false) {
        eprintln!("  Claude Code: MCP server disabled in Claude Code config, skipped");
        return Ok(ClaudeRegistration::Disabled);
    }
    if claude_entry_points_at(&previous, &binary_str) {
        eprintln!("  Claude Code: existing user registration confirmed");
        return Ok(ClaudeRegistration::Verified);
    }
    if !claude_entry_can_repoint(&previous, previous_command.as_deref()) {
        return Err(McpFailure {
            summary: "Claude Code MCP registration is held by a foreign or customized entry."
                .to_string(),
            detail: format!(
                "Review the existing user entry with `claude mcp get {MCP_SERVER_NAME}`."
            ),
        });
    }
    eprintln!("  Existing registration found — repointing it at {binary_str}");

    match mcp_remove() {
        Ok(ref out) if out.status.success() => {}
        Ok(out) => {
            // The old entry is still in place: report and stop.
            return Err(mcp_registration_error(
                &binary_str,
                &format!(
                    "`claude mcp remove` failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                ),
                &PriorEntry::Intact(previous_command),
            ));
        }
        Err(e) => {
            return Err(mcp_registration_error(
                &binary_str,
                &format!("could not run `claude mcp remove`: {e}"),
                &PriorEntry::Intact(previous_command),
            ));
        }
    }

    // Exactly one retry: a second failure is a real problem, not a race.
    let retry_stderr = match mcp_add(&binary_str) {
        Ok(retry) if retry.status.success() => return confirm_claude_registration(&binary_str),
        Ok(retry) => String::from_utf8_lossy(&retry.stderr).into_owned(),
        Err(e) => format!("could not run `claude mcp add`: {e}"),
    };

    // The name was free when we removed ours, so "already exists" here means
    // something else claimed it in between. Putting our snapshot back would
    // fail the same way, and an entry IS present — say so instead.
    let prior = if classify_add_failure(&retry_stderr) == AddFailure::AlreadyRegistered {
        PriorEntry::Occupied(current_mcp_entry().as_ref().and_then(entry_command))
    } else {
        restore_previous(&previous)
    };

    Err(mcp_registration_error(&binary_str, &retry_stderr, &prior))
}

/// How a `claude mcp …` run ended.
#[derive(Debug, PartialEq, Eq)]
enum ClaudeOutcome {
    Succeeded,
    /// The name is taken. During a restore that means somebody else got there
    /// first, which is a different situation from a plain failure.
    AlreadyRegistered,
    Failed,
}

fn run_claude(args: &[String]) -> ClaudeOutcome {
    match std::process::Command::new("claude")
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
    {
        Ok(out) if out.status.success() => ClaudeOutcome::Succeeded,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if classify_add_failure(&stderr) == AddFailure::AlreadyRegistered {
                ClaudeOutcome::AlreadyRegistered
            } else {
                ClaudeOutcome::Failed
            }
        }
        Err(_) => ClaudeOutcome::Failed,
    }
}

/// The legacy `claude mcp add` argv that reproduces a snapshot, or None when
/// this form cannot express it.
///
/// Only stdio entries qualify: an SSE or HTTP registration needs `--transport`
/// and a URL, and inventing an executable name for one would be a lie. The
/// `--` matters — Claude Code's own help requires it before a subprocess
/// command, and without it an ordinary `args: ["--serve"]` is parsed as a flag
/// to `claude` itself and the restore fails with the entry already deleted.
fn legacy_restore_args(previous: &serde_json::Value) -> Option<Vec<String>> {
    // A missing field is the historical stdio shape; a present field of the
    // wrong type is an entry this form cannot express, not one to guess at.
    match previous.get("type") {
        None => {}
        Some(t) if t.as_str() == Some("stdio") => {}
        Some(_) => return None,
    }
    let command = previous.get("command")?.as_str()?.to_string();

    let mut args = vec![
        "mcp".to_string(),
        "add".to_string(),
        "-s".to_string(),
        "user".to_string(),
        MCP_SERVER_NAME.to_string(),
        "--".to_string(),
        command,
    ];
    if let Some(extra) = previous.get("args") {
        for value in extra.as_array()? {
            // A non-string argument cannot be replayed on a command line, so
            // the whole fallback is off rather than silently lossy.
            args.push(value.as_str()?.to_string());
        }
    }
    Some(args)
}

/// Put back the entry we removed, whole.
///
/// `claude mcp add-json` replays the captured object exactly — `args`, `env`
/// and anything else Claude Code stored. Older Claude Code releases have no
/// `add-json`, so there is one fallback for stdio entries that loses `env`;
/// the message says so. Anything else is reported as lost, with the snapshot
/// printed so the user can replay it by hand. One attempt each, and the result
/// is reported either way since the caller is already returning an error.
fn restore_previous(previous: &serde_json::Value) -> PriorEntry {
    let command = entry_command(previous);
    let snapshot = serde_json::to_string(previous).ok();

    if let Some(json) = &snapshot {
        let args = [
            "mcp".to_string(),
            "add-json".to_string(),
            MCP_SERVER_NAME.to_string(),
            json.clone(),
            "-s".to_string(),
            "user".to_string(),
        ];
        match run_claude(&args) {
            ClaudeOutcome::Succeeded => {
                return PriorEntry::Restored {
                    command,
                    exact: true,
                }
            }
            ClaudeOutcome::AlreadyRegistered => {
                return PriorEntry::Occupied(current_mcp_entry().as_ref().and_then(entry_command))
            }
            ClaudeOutcome::Failed => {}
        }
    }

    if let Some(args) = legacy_restore_args(previous) {
        match run_claude(&args) {
            ClaudeOutcome::Succeeded => {
                return PriorEntry::Restored {
                    command,
                    exact: false,
                }
            }
            ClaudeOutcome::AlreadyRegistered => {
                return PriorEntry::Occupied(current_mcp_entry().as_ref().and_then(entry_command))
            }
            ClaudeOutcome::Failed => {}
        }
    }

    PriorEntry::Lost {
        command,
        snapshot: snapshot.unwrap_or_else(|| previous.to_string()),
    }
}

/// Save the Anthropic API key to ~/.claude-self-reflect/.env
fn save_anthropic_key(csr_dir: &Path, key: &str) -> Result<()> {
    let env_path = csr_dir.join(".env");

    // Read existing .env content if it exists
    let mut content = if env_path.exists() {
        let existing = std::fs::read_to_string(&env_path)?;
        // Remove existing ANTHROPIC_API_KEY lines
        existing
            .lines()
            .filter(|line| !line.starts_with("ANTHROPIC_API_KEY="))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };

    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&format!("ANTHROPIC_API_KEY={}\n", key));

    // Atomic write
    let tmp_path = env_path.with_extension("env.tmp");
    std::fs::write(&tmp_path, &content)?;
    std::fs::rename(&tmp_path, &env_path)?;

    Ok(())
}

/// Count total JSONL files across all project directories.
fn count_total_files(projects_dir: &Path) -> usize {
    let projects = match import::discover_projects(projects_dir) {
        Ok(p) => p,
        Err(_) => return 0,
    };
    let mut count = 0;
    for (dir, _) in &projects {
        if let Ok(files) = import::list_conversation_jsonl_files(dir) {
            count += files.len();
        }
    }
    count
}

// ---------------------------------------------------------------------------
// The background daemon (launchd agent)
// ---------------------------------------------------------------------------

/// The launchd label the daemon runs under. `scripts/launchd/`, the installers
/// (`kickstart`) and `vector_ipc::launchd_database` all name this file.
pub const DAEMON_LABEL: &str = "com.ramakay.csr-engine.daemon";

/// First line of a plist this module wrote. A plist without it was written by a
/// person (the manual steps older docs describe) and is left alone while its
/// binary still exists.
pub(crate) const DAEMON_PLIST_MARKER: &str = "<!-- Written by `csr-engine setup`; setup rewrites this file when the install changes. Hand edits belong in a plist without this line. -->";

/// Everything the agent plist depends on. Plain data, so the rendering is a pure
/// function and a test never touches the real `~/Library/LaunchAgents`.
#[derive(Debug, Clone)]
struct DaemonAgentSpec {
    /// Absolute path of the running engine binary.
    engine: std::path::PathBuf,
    home: std::path::PathBuf,
    db_path: std::path::PathBuf,
    projects_dir: std::path::PathBuf,
    /// Where `claude` resolved when setup ran, if anywhere. The daemon's
    /// narratives and dream passes run it, and launchd starts with a bare PATH.
    claude_dir: Option<std::path::PathBuf>,
    /// Environment the agent carries besides PATH: the `CSR_*` choices of the
    /// setup process, merged with what an existing agent already had. launchd
    /// does not inherit the shell, so a switch that is not written here is off.
    env: std::collections::BTreeMap<String, String>,
    /// Pid recorded in `daemon.lock` while something holds it, else `None`. A
    /// daemon nobody asked launchd to run (a terminal, another label) is seen
    /// through this, so setup does not start a second one beside it.
    lock_holder: Option<u32>,
}

impl DaemonAgentSpec {
    fn plist_path(&self) -> std::path::PathBuf {
        self.home
            .join("Library/LaunchAgents")
            .join(format!("{DAEMON_LABEL}.plist"))
    }

    fn data_dir(&self) -> std::path::PathBuf {
        self.home.join(".claude-self-reflect")
    }
}

#[path = "setup_daemon_plist.rs"]
mod daemon_plist;
pub use daemon_plist::{daemon_stop_wait, DAEMON_EXIT_TIMEOUT};
use daemon_plist::{render_daemon_plist, xml_escape};

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// A value in an XML property list, as far as the daemon agent needs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PlistValue {
    Text(String),
    List(Vec<PlistValue>),
    Dict(Vec<(String, PlistValue)>),
    /// `<true/>`, `<integer>`, ...: present, not needed.
    Other,
}

impl PlistValue {
    fn get(&self, key: &str) -> Option<&PlistValue> {
        match self {
            PlistValue::Dict(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            PlistValue::Text(t) => Some(t),
            _ => None,
        }
    }
}

/// Split XML into tags and text. Comments, the XML declaration and the doctype
/// are dropped.
fn plist_tokens(xml: &str) -> Vec<(bool, &str)> {
    // (is_tag, content)
    let mut out = Vec::new();
    let mut rest = xml;
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix("<!--") {
            rest = stripped.find("-->").map_or("", |i| &stripped[i + 3..]);
        } else if rest.starts_with("<?") || rest.starts_with("<!") {
            rest = rest.find('>').map_or("", |i| &rest[i + 1..]);
        } else if let Some(stripped) = rest.strip_prefix('<') {
            let Some(end) = stripped.find('>') else { break };
            out.push((true, &stripped[..end]));
            rest = &stripped[end + 1..];
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            out.push((false, &rest[..end]));
            rest = &rest[end..];
        }
    }
    out
}

fn plist_value(tokens: &[(bool, &str)], at: &mut usize) -> Option<PlistValue> {
    while *at < tokens.len() && !tokens[*at].0 {
        *at += 1; // whitespace between elements
    }
    let (_, tag) = *tokens.get(*at)?;
    *at += 1;
    if tag.ends_with('/') {
        return Some(PlistValue::Other);
    }
    match tag {
        "string" => {
            let mut text = String::new();
            while let Some(&(is_tag, content)) = tokens.get(*at) {
                *at += 1;
                if is_tag {
                    break; // </string>
                }
                text.push_str(content);
            }
            Some(PlistValue::Text(xml_unescape(&text)))
        }
        "array" => {
            let mut items = Vec::new();
            loop {
                while *at < tokens.len() && !tokens[*at].0 {
                    *at += 1;
                }
                match tokens.get(*at) {
                    Some((true, "/array")) => {
                        *at += 1;
                        return Some(PlistValue::List(items));
                    }
                    Some(_) => items.push(plist_value(tokens, at)?),
                    None => return None,
                }
            }
        }
        "dict" => {
            let mut pairs = Vec::new();
            loop {
                while *at < tokens.len() && !tokens[*at].0 {
                    *at += 1;
                }
                match tokens.get(*at) {
                    Some((true, "/dict")) => {
                        *at += 1;
                        return Some(PlistValue::Dict(pairs));
                    }
                    Some((true, "key")) => {
                        *at += 1;
                        let key = match tokens.get(*at) {
                            Some((false, text)) => {
                                *at += 1;
                                xml_unescape(text)
                            }
                            _ => String::new(),
                        };
                        *at += 1; // </key>
                        pairs.push((key, plist_value(tokens, at)?));
                    }
                    _ => return None,
                }
            }
        }
        _ => {
            // <integer>, <real>, <date>, <data>: skip to the closing tag.
            while let Some(&(is_tag, content)) = tokens.get(*at) {
                *at += 1;
                if is_tag && content.starts_with('/') {
                    break;
                }
            }
            Some(PlistValue::Other)
        }
    }
}

/// The top-level dictionary of an XML property list. `None` for anything else
/// (a binary plist, a truncated file).
fn parse_plist(xml: &str) -> Option<PlistValue> {
    let tokens = plist_tokens(xml);
    let mut at = 0;
    while at < tokens.len() && !(tokens[at].0 && tokens[at].1.starts_with("plist")) {
        at += 1;
    }
    at += 1;
    plist_value(&tokens, &mut at).filter(|v| matches!(v, PlistValue::Dict(_)))
}

/// The parts of a launchd agent that setup compares and carries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AgentFacts {
    program_args: Vec<String>,
    env: std::collections::BTreeMap<String, String>,
}

fn agent_facts(plist: &PlistValue) -> AgentFacts {
    let strings = |value: Option<&PlistValue>| -> Vec<String> {
        match value {
            Some(PlistValue::List(items)) => items
                .iter()
                .filter_map(|i| i.text().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    };
    let env = match plist.get("EnvironmentVariables") {
        Some(PlistValue::Dict(pairs)) => pairs
            .iter()
            .filter_map(|(k, v)| v.text().map(|t| (k.clone(), t.to_owned())))
            .collect(),
        _ => Default::default(),
    };
    AgentFacts {
        program_args: strings(plist.get("ProgramArguments")),
        env,
    }
}

/// One of the strings launchd reads to find the executable.
#[derive(Clone)]
enum ProgramString {
    /// Plain text in one run: decoded value and the byte range to splice.
    Plain(String, std::ops::Range<usize>),
    /// Empty, self-closing, or holding a comment, CDATA or other markup. It
    /// cannot be spliced without parsing XML in full, so it is never edited.
    /// The value is what it reads as, when that can be told.
    Opaque(Option<String>),
}

impl ProgramString {
    fn value(&self) -> Option<&str> {
        match self {
            ProgramString::Plain(value, _) => Some(value),
            ProgramString::Opaque(value) => value.as_deref(),
        }
    }

    /// Setup cannot tell what it names, or it names nothing that exists.
    fn is_dead(&self) -> bool {
        self.value().is_none_or(|v| !Path::new(v).exists())
    }
}

/// What a string with markup in it reads as: comments dropped, CDATA taken
/// literally, entities decoded. `None` for any other markup.
fn read_marked_up(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(at) = rest.find('<') {
        out.push_str(&xml_unescape(&rest[..at]));
        rest = &rest[at..];
        if let Some(body) = rest.strip_prefix("<!--") {
            rest = &body[body.find("-->")? + 3..];
        } else {
            let body = rest.strip_prefix("<![CDATA[")?;
            let end = body.find("]]>")?;
            out.push_str(&body[..end]);
            rest = &body[end + 3..];
        }
    }
    out.push_str(&xml_unescape(rest));
    Some(out)
}

/// The two strings launchd reads to find the executable.
#[derive(Default)]
struct ProgramSpans {
    /// The top-level `Program` string: the file launchd executes when present.
    program: Option<ProgramString>,
    /// The first string of the top-level `ProgramArguments` array.
    first_arg: Option<ProgramString>,
}

/// Find `Program` and `ProgramArguments[0]` structurally: only keys that are
/// direct children of the plist's top-level dict count, so a same-named key or
/// an equal string inside EnvironmentVariables or any nested dict is never
/// mistaken for them. A string that is not plain text in one run is reported as
/// opaque rather than parsed.
fn plist_program_spans(text: &str) -> ProgramSpans {
    let tokens = plist_tokens(text);
    let offset = |s: &str| s.as_ptr() as usize - text.as_ptr() as usize;
    // a `<string>` element at `at` (after whitespace)
    let string_at = |mut at: usize| -> Option<ProgramString> {
        while tokens.get(at).is_some_and(|t| !t.0) {
            at += 1;
        }
        let &(true, tag) = tokens.get(at)? else {
            return None;
        };
        match tag {
            "string/" => Some(ProgramString::Opaque(Some(String::new()))),
            "string" => {
                let start = offset(tag) + tag.len() + 1; // past the '>'
                let len = text[start..].find("</string>")?;
                let raw = &text[start..start + len];
                Some(if raw.is_empty() {
                    ProgramString::Opaque(Some(String::new()))
                } else if raw.contains('<') {
                    ProgramString::Opaque(read_marked_up(raw))
                } else {
                    ProgramString::Plain(xml_unescape(raw), start..start + len)
                })
            }
            _ => None,
        }
    };
    let mut found = ProgramSpans::default();
    let mut at = 0;
    while at < tokens.len() && !(tokens[at].0 && tokens[at].1.starts_with("plist")) {
        at += 1;
    }
    at += 1;
    while tokens.get(at).is_some_and(|t| !t.0) {
        at += 1;
    }
    if tokens.get(at) != Some(&(true, "dict")) {
        return found;
    }
    at += 1;
    loop {
        while tokens.get(at).is_some_and(|t| !t.0) {
            at += 1;
        }
        let Some((true, "key")) = tokens.get(at).copied() else {
            return found;
        };
        at += 1;
        let key = match tokens.get(at) {
            Some((false, name)) => {
                at += 1;
                xml_unescape(name)
            }
            _ => String::new(),
        };
        at += 1; // </key>
        let value_start = at;
        match key.as_str() {
            "Program" if found.program.is_none() => found.program = string_at(value_start),
            "ProgramArguments" if found.first_arg.is_none() => {
                let mut inner = value_start;
                while tokens.get(inner).is_some_and(|t| !t.0) {
                    inner += 1;
                }
                if tokens.get(inner) == Some(&(true, "array")) {
                    found.first_arg = string_at(inner + 1);
                }
            }
            _ => {}
        }
        // step over the whole value, nested or not
        if plist_value(&tokens, &mut at).is_none() {
            return found;
        }
    }
}

/// A launchd agent file that runs `csr-engine daemon`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DaemonAgentFile {
    pub label: String,
    pub path: std::path::PathBuf,
}

/// Every `*.plist` under `<home>/Library/LaunchAgents` whose arguments run
/// `csr-engine daemon`, whatever it is called.
pub(crate) fn daemon_agents_on_disk(home: &Path) -> Vec<DaemonAgentFile> {
    let Ok(entries) = std::fs::read_dir(home.join("Library/LaunchAgents")) else {
        return Vec::new();
    };
    let mut found: Vec<DaemonAgentFile> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        // exactly `.plist`: `x.plist.bak-2026` is a saved copy launchd never loads
        .filter(|path| path.extension().is_some_and(|ext| ext == "plist"))
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            if text.len() > 1 << 20 {
                return None;
            }
            let plist = parse_plist(&text)?;
            let args = agent_facts(&plist).program_args;
            let program = Path::new(args.first()?).file_name()?.to_str()?.to_owned();
            if program != "csr-engine" || !args.iter().skip(1).any(|a| a == "daemon") {
                return None;
            }
            let label = plist
                .get("Label")
                .and_then(PlistValue::text)
                .map(str::to_owned)
                .or_else(|| path.file_stem()?.to_str().map(str::to_owned))?;
            Some(DaemonAgentFile { label, path })
        })
        .collect();
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// The pid in `daemon.lock` while something holds the lock.
pub(crate) fn daemon_lock_holder(home: &Path) -> Option<u32> {
    let lock = home.join(".claude-self-reflect/daemon.lock");
    crate::daemon::lock_file_held(&lock)
        .then(|| std::fs::read_to_string(&lock).ok())
        .flatten()
        .and_then(|text| text.trim().parse().ok())
}

/// Keys launchd adds to a loaded job's environment. They are not the agent's
/// own configuration and must never be written back into a plist.
const LAUNCHD_INJECTED_ENV: [&str; 2] = ["XPC_SERVICE_NAME", "OSLogRateLimit"];

/// The setup process choices that the daemon should keep.
fn carried_process_env(
    vars: impl IntoIterator<Item = (String, String)>,
) -> std::collections::BTreeMap<String, String> {
    vars.into_iter()
        .filter(|(key, value)| {
            if key == "CODEX_HOME" {
                !value.is_empty()
            } else {
                key.starts_with("CSR_")
                    && !consent::SETUP_ONLY_ENV.contains(&key.as_str())
                    && !key.starts_with("CSR_BUILD_")
            }
        })
        .map(|(key, value)| {
            if key == "CODEX_HOME" {
                (
                    key,
                    absolute(Path::new(&value)).to_string_lossy().into_owned(),
                )
            } else {
                (key, value)
            }
        })
        .collect()
}

/// What `launchctl print gui/<uid>/<label>` says about a loaded job.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LoadedJob {
    pid: Option<u32>,
    arguments: Vec<String>,
    env: std::collections::BTreeMap<String, String>,
}

/// Parse `launchctl print` output. Only the top-level `arguments`,
/// `environment` and `pid` entries count: `inherited environment` and `default
/// environment` blocks sit beside them and are not the job's own.
fn parse_launchctl_print(text: &str) -> LoadedJob {
    let mut job = LoadedJob::default();
    let mut block: Option<&str> = None;
    for line in text.lines() {
        let depth = line.len() - line.trim_start_matches('\t').len();
        let body = line.trim();
        if let Some(open) = block {
            if depth <= 1 {
                block = None; // the closing brace, or the next top-level entry
            } else {
                match open {
                    "arguments" => job.arguments.push(body.to_owned()),
                    _ => {
                        if let Some((key, value)) = body.split_once(" => ") {
                            job.env.insert(key.to_owned(), value.to_owned());
                        }
                    }
                }
                continue;
            }
        }
        if depth != 1 {
            continue;
        }
        if body == "arguments = {" {
            block = Some("arguments");
        } else if body == "environment = {" {
            block = Some("environment");
        } else if let Some(pid) = body.strip_prefix("pid = ") {
            job.pid = pid.trim().parse().ok();
        }
    }
    job.env
        .retain(|key, _| !LAUNCHD_INJECTED_ENV.contains(&key.as_str()));
    job
}

/// The agent's environment after setup. The file on disk is what the user can
/// read and edit, so when it exists and parses it is the whole truth about
/// which keys the agent has: a key deleted from it while the job is still
/// loaded stays deleted. The loaded job's environment is the fallback only when
/// there is no readable file. Then what this run was given overrides. PATH is
/// setup's alone. The second value says where each came from.
fn merge_agent_env(
    loaded: &std::collections::BTreeMap<String, String>,
    on_disk: Option<&std::collections::BTreeMap<String, String>>,
    this_run: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, (String, &'static str)> {
    let mut merged = std::collections::BTreeMap::new();
    let earlier = match on_disk {
        Some(file) => (file, "the existing agent"),
        None => (loaded, "the loaded agent"),
    };
    for (source, label) in [earlier, (this_run, "this run")] {
        for (key, value) in source {
            let foreign = [&LAUNCHD_INJECTED_ENV[..], &consent::SETUP_ONLY_ENV[..]].concat();
            if key != "PATH" && !foreign.contains(&key.as_str()) {
                merged.insert(key.clone(), (value.clone(), label));
            }
        }
    }
    merged
}

/// The sentences setup prints about what it carried into the agent.
fn carried_notes(
    merged: &std::collections::BTreeMap<String, (String, &'static str)>,
    old_path: Option<&str>,
    new_path: &str,
    plist: &Path,
) -> Vec<String> {
    let mut notes = Vec::new();
    if !merged.is_empty() {
        let items: Vec<String> = merged
            .iter()
            .map(|(key, (value, source))| {
                if key.starts_with("CSR_") {
                    format!("{key}={value} (from {source})")
                } else {
                    format!("{key} (from {source})")
                }
            })
            .collect();
        notes.push(format!(
            "Carried into the daemon agent: {}.",
            items.join(", ")
        ));
    }
    if let Some(old) = old_path.filter(|old| *old != new_path) {
        notes.push(format!(
            "PATH in the agent was replaced (setup owns it): {old} -> {new_path}"
        ));
    }
    if merged
        .get("CSR_NO_DREAMING")
        .is_some_and(|(v, _)| matches!(v.trim(), "1" | "true"))
    {
        notes.push(format!(
            "CSR_NO_DREAMING is set, so the daemon will not dream whatever you answered at step 7. Remove that key from {} to turn dreaming on.",
            plist.display()
        ));
    }
    notes
}

/// What the daemon step did, for the one summary line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonOutcome {
    /// `CSR_NO_DAEMON` is set: nothing was written or started.
    OptedOut,
    /// Not macOS: nothing was written; the run command is printed.
    Manual,
    /// The agent is installed and launchd was told to run it.
    Running { rewritten: bool },
    /// An agent somebody wrote by hand was kept and started.
    KeptExisting,
    /// A daemon is running that launchd does not own under any label setup
    /// knows. Setup added no second one.
    AlreadyRunning { pid: u32 },
    /// A step failed; the text is the exact reason.
    Failed(String),
}

/// One `launchctl` call: its stdout when it exited 0, otherwise its stderr.
type LaunchctlRun<'a> = dyn FnMut(&[&str]) -> std::result::Result<String, String> + 'a;

/// What the daemon step did, and what it has to tell the user besides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonRun {
    pub outcome: DaemonOutcome,
    /// The launchd label the daemon job runs under: ours, or one found.
    pub label: String,
    /// Pid of the job before this run touched it, if it was running. A pid
    /// that is still the same afterwards is the old process, not a start.
    pub previous_pid: Option<u32>,
    /// Extra lines for the summary (what was carried, what was replaced).
    pub notes: Vec<String>,
}

/// `CSR_NO_DAEMON=1` (or `true`) is the opt-out.
fn daemon_opted_out() -> bool {
    std::env::var("CSR_NO_DAEMON").is_ok_and(|v| matches!(v.trim(), "1" | "true"))
}

/// Write the agent plist when it differs, load it, and make sure the daemon runs.
///
/// An identical plist is preserved. Every loaded job is booted out and allowed
/// to exit before the plist or daemon is replaced.
fn install_daemon_agent(
    spec: &DaemonAgentSpec,
    uid: u32,
    launchctl: &mut LaunchctlRun,
    pause: &dyn Fn(Duration),
    daemon_exited: &dyn Fn(&Path, Option<u32>) -> bool,
) -> DaemonRun {
    // Which job is the daemon? Ours by default. A hand-installed agent under
    // another label is the daemon already: adopt it rather than add a second
    // job that would fight it for the lock.
    let canonical = AgentTarget {
        label: DAEMON_LABEL.to_owned(),
        plist: spec.plist_path(),
    };
    let canonical_text = std::fs::read_to_string(&canonical.plist).ok();
    let canonical_loaded = launchctl(&["print", &canonical.job(uid)]);
    let others: Vec<DaemonAgentFile> = daemon_agents_on_disk(&spec.home)
        .into_iter()
        .filter(|agent| agent.path != canonical.plist)
        .collect();
    let mut notes = Vec::new();
    let (target, adopted) = if canonical_text.is_none() && canonical_loaded.is_err() {
        match others.first() {
            Some(agent) => (
                AgentTarget {
                    label: agent.label.clone(),
                    plist: agent.path.clone(),
                },
                true,
            ),
            None => {
                if let Some(pid) = spec.lock_holder {
                    return DaemonRun {
                        outcome: DaemonOutcome::AlreadyRunning { pid },
                        label: canonical.label,
                        previous_pid: None,
                        notes,
                    };
                }
                (canonical, false)
            }
        }
    } else {
        (canonical, false)
    };
    for other in others.iter().filter(|o| o.path != target.plist) {
        notes.push(format!(
            "Another agent also runs the daemon: {} ({}). Two jobs compete for the one daemon lock; keep one: launchctl bootout gui/{uid}/{}",
            other.label,
            other.path.display(),
            other.label
        ));
    }
    let plist = target.plist.clone();
    let existing = if adopted {
        std::fs::read_to_string(&plist).ok()
    } else {
        canonical_text
    };
    let loaded_text = if adopted {
        launchctl(&["print", &target.job(uid)]).ok()
    } else {
        canonical_loaded.ok()
    };

    // What an existing agent already carries must survive: launchd does not
    // inherit the shell, so a dropped kill switch silently turns the work on.
    let loaded_job = loaded_text
        .as_deref()
        .map(parse_launchctl_print)
        .unwrap_or_default();
    let on_disk = existing
        .as_deref()
        .and_then(parse_plist)
        .map(|p| agent_facts(&p));
    let merged = merge_agent_env(
        &loaded_job.env,
        on_disk.as_ref().map(|facts| &facts.env),
        &spec.env,
    );
    let mut spec = spec.clone();
    spec.env = merged
        .iter()
        .map(|(key, (value, _))| (key.clone(), value.clone()))
        .collect();
    let old_path = on_disk
        .as_ref()
        .and_then(|facts| facts.env.get("PATH"))
        .or_else(|| loaded_job.env.get("PATH"))
        .cloned();
    notes.extend(carried_notes(
        &merged,
        old_path.as_deref(),
        &spec.path_env(),
        &plist,
    ));

    let previous_pid = loaded_job.pid;
    let outcome = apply_daemon_agent(
        &spec,
        &target,
        adopted,
        existing,
        loaded_text.as_ref().map(|_| loaded_job),
        uid,
        launchctl,
        pause,
        daemon_exited,
        &mut notes,
    );
    DaemonRun {
        outcome,
        label: target.label,
        previous_pid,
        notes,
    }
}

/// The launchd job a run installs or adopts.
struct AgentTarget {
    label: String,
    plist: std::path::PathBuf,
}

impl AgentTarget {
    fn job(&self, uid: u32) -> String {
        format!("gui/{uid}/{}", self.label)
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_daemon_agent(
    spec: &DaemonAgentSpec,
    agent: &AgentTarget,
    adopted: bool,
    existing: Option<String>,
    loaded_job: Option<LoadedJob>,
    uid: u32,
    launchctl: &mut LaunchctlRun,
    pause: &dyn Fn(Duration),
    daemon_exited: &dyn Fn(&Path, Option<u32>) -> bool,
    notes: &mut Vec<String>,
) -> DaemonOutcome {
    let plist = agent.plist.clone();
    // A plist without our marker is the user's. It is never regenerated: while
    // its binary exists (or setup cannot read it) it is only started; when the
    // binary is gone, that one path is repaired and nothing else is touched.
    let (foreign, wanted) = match existing.as_deref() {
        Some(text) if adopted || !text.contains(DAEMON_PLIST_MARKER) => {
            // nothing was merged into a file we do not write
            notes.retain(|n| n.starts_with("Another agent"));
            let found = plist_program_spans(text);
            // launchd executes Program when there is one; otherwise argv[0].
            // Whatever it would run, if gone, is repaired in place, and a dead
            // argv[0] next to it is repaired with it. A live Program leaves a
            // stale argv[0] label alone: it does not stop the daemon starting.
            let runs_dead = found
                .program
                .as_ref()
                .or(found.first_arg.as_ref())
                .is_some_and(ProgramString::is_dead);
            if !runs_dead {
                (true, text.to_owned())
            } else {
                let engine = xml_escape(&spec.engine.to_string_lossy());
                let mut targets: Vec<&ProgramString> = Vec::new();
                targets.extend(found.program.as_ref());
                targets.extend(found.first_arg.as_ref().filter(|a| a.is_dead()));
                let mut spans = Vec::new();
                let mut gone: Vec<String> = Vec::new();
                let mut opaque = false;
                for target in targets {
                    match target {
                        ProgramString::Plain(value, span) => {
                            spans.push(span.clone());
                            if !gone.contains(value) {
                                gone.push(value.clone());
                            }
                        }
                        ProgramString::Opaque(_) => opaque = true,
                    }
                }
                if opaque {
                    notes.push(format!(
                        "Your agent {} ({}) points at a program that is gone, in a string setup will not edit in place (empty, a comment or CDATA). It is left untouched. Fix it by hand: set Program or the first ProgramArguments string to {}.",
                        agent.label,
                        plist.display(),
                        spec.engine.display()
                    ));
                    (true, text.to_owned())
                } else {
                    notes.push(format!(
                        "Your agent pointed at {}, which is gone. Repaired {} to {}; the rest of {} is unchanged.",
                        gone.join(" and "),
                        if spans.len() == 1 { "that one path" } else { "those paths" },
                        spec.engine.display(),
                        plist.display()
                    ));
                    spans.sort_by_key(|span| std::cmp::Reverse(span.start));
                    let mut repaired = text.to_owned();
                    for span in spans {
                        repaired.replace_range(span, &engine);
                    }
                    (true, repaired)
                }
            }
        }
        _ => (false, render_daemon_plist(spec)),
    };
    let rewrite = existing.as_deref() != Some(wanted.as_str());

    let domain = format!("gui/{uid}");
    let target = agent.job(uid);
    let plist_arg = plist.to_string_lossy().into_owned();

    if loaded_job.is_some() {
        // kickstart does not re-read the file: unload, and check it happened
        // before anything is written, so the file never gets ahead of the job.
        // launchd keeps the job until the old daemon's graceful stop (~20 s) is over.
        let _ = launchctl(&["bootout", &target]);
        if let Err(waited) = wait_for_unload(launchctl, &target, pause) {
            return DaemonOutcome::Failed(format!(
                "launchd still loaded {} {} s after bootout (the old daemon had not exited), so the new settings were not applied. Run: launchctl bootout {target}",
                agent.label, waited.as_secs()
            ));
        }
        let recorded = loaded_job.and_then(|job| job.pid);
        if let Err(e) = install::wait_for_exit(
            &spec.home.join(".claude-self-reflect/daemon.lock"),
            recorded,
            pause,
            daemon_exited,
        ) {
            return DaemonOutcome::Failed(e.to_string());
        }
    }
    if rewrite {
        if let Err(e) = std::fs::create_dir_all(spec.data_dir().join("logs")) {
            return DaemonOutcome::Failed(format!("could not create the log folder: {e}"));
        }
        if let Some(dir) = plist.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                return DaemonOutcome::Failed(format!("could not create {}: {e}", dir.display()));
            }
        }
        let tmp = plist.with_extension("plist.tmp");
        if let Err(e) = std::fs::write(&tmp, &wanted).and_then(|()| std::fs::rename(&tmp, &plist)) {
            let _ = std::fs::remove_file(&tmp);
            return DaemonOutcome::Failed(format!("could not write {}: {e}", plist.display()));
        }
    }

    // Not loaded (fresh, or just booted out): load it, which starts it.
    let mut last = String::new();
    for attempt in 0..6 {
        if attempt > 0 {
            pause(Duration::from_millis(500));
        }
        match launchctl(&["bootstrap", &domain, &plist_arg]) {
            Ok(_) => {
                return if foreign {
                    DaemonOutcome::KeptExisting
                } else {
                    DaemonOutcome::Running { rewritten: rewrite }
                };
            }
            Err(e) => last = e,
        }
    }
    DaemonOutcome::Failed(last)
}

/// The daemon step of setup. Never stops setup (every other part works without it), but a
/// `Failed` start makes setup exit non-zero at the end, so no installer prints "Done" over it.
fn daemon_step(
    spec: &DaemonAgentSpec,
    opted_out: bool,
    macos: bool,
    uid: u32,
    launchctl: &mut LaunchctlRun,
    pause: &dyn Fn(Duration),
) -> DaemonRun {
    let bare = |outcome| DaemonRun {
        outcome,
        label: DAEMON_LABEL.to_owned(),
        previous_pid: None,
        notes: Vec::new(),
    };
    if opted_out {
        bare(DaemonOutcome::OptedOut)
    } else if !macos {
        bare(DaemonOutcome::Manual)
    } else {
        install_daemon_agent(spec, uid, launchctl, pause, &install::daemon_exited)
    }
}

/// [`daemon_step`] against the real machine: the text to print, and whether the step failed.
fn daemon_step_live(db_path: &Path, projects_dir: &Path, opted_out: bool) -> (String, bool) {
    let home = dirs::home_dir().unwrap_or_default();
    let engine = stable_engine_path(
        std::env::args_os().next().as_deref(),
        &std::env::current_dir().unwrap_or_default(),
        std::env::var_os("PATH").as_deref(),
        &std::env::current_exe().unwrap_or_default(),
    );
    let spec = DaemonAgentSpec {
        engine: engine.clone(),
        home: home.clone(),
        db_path: absolute(db_path),
        projects_dir: absolute(projects_dir),
        claude_dir: find_on_path("claude").and_then(|p| p.parent().map(Path::to_path_buf)),
        env: carried_process_env(std::env::vars()),
        lock_holder: daemon_lock_holder(&home),
    };
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let run = daemon_step(
        &spec,
        opted_out,
        cfg!(target_os = "macos"),
        uid,
        &mut install::real_launchctl,
        &std::thread::sleep,
    );
    let mut text = daemon_report(&run, &engine);
    for note in &run.notes {
        text.push_str(&format!("  {note}\n"));
    }
    if matches!(
        run.outcome,
        DaemonOutcome::Running { .. } | DaemonOutcome::KeptExisting
    ) {
        let job = format!("gui/{uid}/{}", run.label);
        let lock = home.join(".claude-self-reflect/daemon.lock");
        let confirmed = wait_for_daemon(
            run.previous_pid,
            80,
            &mut || DaemonProbe {
                job_pid: install::real_launchctl(&["print", &job])
                    .ok()
                    .and_then(|text| parse_launchctl_print(&text).pid),
                lock_held: crate::daemon::lock_file_held(&lock),
                lock_pid: std::fs::read_to_string(&lock)
                    .ok()
                    .and_then(|t| t.trim().parse().ok()),
            },
            &|| std::thread::sleep(Duration::from_millis(250)),
        );
        text.push_str(if confirmed {
            "  Daemon is running.\n"
        } else {
            "  launchd has the daemon job, but the process it started has not taken the lock yet (a large corpus loads slowly). Check: csr-engine status\n"
        });
    }
    (text, daemon_step_failed(&run.outcome))
}

/// `path` made absolute against `cwd` (the directory the user ran setup from).
fn absolute_in(cwd: &Path, path: &Path) -> std::path::PathBuf {
    let joined = cwd.join(path);
    std::path::absolute(&joined).unwrap_or(joined)
}

/// The path to store for this binary. Not the canonical one: a symlink such as
/// `~/.local/bin/csr-engine` that an upgrade repoints keeps working, while the
/// versioned file it pointed at may be deleted. The name setup was invoked by
/// (found on PATH, or given as a path) is used when it is the very file that is
/// running; a shim that only leads somewhere else (an npm bin entry) is not.
fn stable_engine_path(
    argv0: Option<&std::ffi::OsStr>,
    cwd: &Path,
    path_var: Option<&std::ffi::OsStr>,
    current_exe: &Path,
) -> std::path::PathBuf {
    let same_file = |candidate: &Path| match (candidate.canonicalize(), current_exe.canonicalize())
    {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    let candidate = argv0.and_then(|name| {
        let name = Path::new(name);
        if name.components().count() > 1 {
            Some(absolute_in(cwd, name))
        } else {
            let path_var = path_var?;
            std::env::split_paths(path_var)
                .map(|dir| absolute_in(cwd, &dir.join(name)))
                .find(|p| p.is_file())
        }
    });
    match candidate {
        Some(path) if path.is_absolute() && same_file(&path) => path,
        _ => current_exe.to_path_buf(),
    }
}

fn absolute(path: &Path) -> std::path::PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The first executable called `name` on PATH.
fn find_on_path(name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

#[path = "setup_daemon_start.rs"]
mod daemon_start;
use daemon_start::{
    daemon_report, daemon_step_failed, wait_for_daemon, wait_for_unload, DaemonProbe,
};

// ---- Codex: the same MCP server, registered with the Codex CLI ----
//
// Codex reads MCP servers from `$CODEX_HOME/config.toml` (default `~/.codex`). Its own CLI
// writes that file, so setup calls `codex mcp add` rather than editing TOML. `codex mcp add`
// is an upsert that rewrites the whole entry: it drops `args`, `env`, `cwd`, timeouts and tool
// filters from the entry it replaces, so an entry with any of those, or one the user disabled,
// is left alone and the user is told why. It also drops comments in and above the
// `[mcp_servers.*]` tables (codex-cli 0.163.0), so the file is copied to a new backup before the add.

/// Hard stop for each `codex mcp` call. Only that child is killed.
const CODEX_TIMEOUT: Duration = Duration::from_secs(30);

/// The result of native Codex registration and read-back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CodexMcpOutcome {
    /// Added, or repointed from an older binary path. `backup` is the copy of the config
    /// taken before the add, when there was a config to copy.
    Registered {
        repointed_from: Option<String>,
        backup: Option<std::path::PathBuf>,
    },
    /// Already points at this binary; nothing was written.
    AlreadyCurrent,
    /// The server is explicitly disabled in Codex.
    Disabled,
    /// An entry exists that setup must not rewrite. `command` is the manual fix.
    LeftAlone { reason: String, command: String },
    /// The add ran but the read-back did not confirm it. The config may already be
    /// rewritten, so the backup is still reported.
    Unverified {
        reason: String,
        backup: Option<std::path::PathBuf>,
        command: String,
    },
    /// A `codex` call failed. `command` is the manual fix.
    Failed { reason: String, command: String },
}

/// `CSR_NO_CODEX_MCP=1` skips the Codex registration.
fn codex_mcp_disabled() -> bool {
    std::env::var_os("CSR_NO_CODEX_MCP").is_some_and(|v| v == "1")
}

/// The command a user runs to register by hand.
fn codex_add_command(binary: &str) -> String {
    format!(
        "codex mcp add {MCP_SERVER_NAME} -- {}",
        crate::shell::shell_quote(binary)
    )
}

/// The stdio command of a `codex mcp get --json` entry.
fn codex_entry_command(entry: &serde_json::Value) -> Option<String> {
    let transport = entry.get("transport")?;
    if transport["type"] != "stdio" {
        return None;
    }
    transport.get("command")?.as_str().map(str::to_string)
}

/// First non-empty line of a `codex` call's output, for an error message.
fn codex_detail(run: &ClaudeRun) -> String {
    let text = if run.stderr.trim().is_empty() {
        &run.stdout
    } else {
        &run.stderr
    };
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let line: String = line.trim().chars().take(240).collect();
    if line.is_empty() {
        "no detail from codex".to_string()
    } else {
        line
    }
}

/// Codex's config file: `$CODEX_HOME/config.toml`, else `~/.codex/config.toml`.
fn codex_config_path() -> Option<std::path::PathBuf> {
    match std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        Some(home) => Some(std::path::PathBuf::from(home).join("config.toml")),
        None => dirs::home_dir().map(|home| home.join(".codex/config.toml")),
    }
}

use crate::bridge::setup_codex_approvals::{self, backup_codex_config, codex_entry_is_bare};

/// Register `binary` as the `claude-self-reflect` MCP server with the Codex CLI at `codex`.
/// `config` is Codex's config file, copied aside before the add.
pub(crate) fn register_codex_mcp(
    codex: &Path,
    config: Option<&Path>,
    binary: &str,
    timeout: Duration,
    can_restore_approvals: bool,
) -> CodexMcpOutcome {
    let command = codex_add_command(binary);
    let failed = |reason: String| CodexMcpOutcome::Failed {
        reason,
        command: command.clone(),
    };
    let get_args = ["mcp", "get", MCP_SERVER_NAME, "--json"];

    let get = match run_with_timeout(codex, &get_args, timeout) {
        Ok(run) => run,
        Err(reason) => return failed(reason),
    };
    let (entry, repointed_from) = if get.success {
        let Some(entry) = first_json(&get.stdout, |v| v["name"] == MCP_SERVER_NAME) else {
            return failed("`codex mcp get` returned no matching JSON entry".to_string());
        };
        let current = codex_entry_command(&entry);
        match entry["enabled"].as_bool() {
            Some(false) => return CodexMcpOutcome::Disabled,
            Some(true) => {}
            None => return failed("`codex mcp get` returned no enabled state".to_string()),
        }
        if current.as_deref() == Some(binary) {
            return if mcp_launch_args(&entry["transport"]["args"]) {
                CodexMcpOutcome::AlreadyCurrent
            } else {
                CodexMcpOutcome::LeftAlone {
                    reason: "the configured arguments do not start the MCP server".to_string(),
                    command,
                }
            };
        }
        (Some(entry), current)
    } else {
        let detail = format!("{}\n{}", get.stderr, get.stdout);
        if !detail.contains("No MCP server named") {
            return failed(format!("`codex mcp get` failed: {}", codex_detail(&get)));
        }
        (None, None)
    };

    if let Some(config) = config {
        match setup_codex_approvals::repoint_blocker(config, can_restore_approvals) {
            Ok(Some(reason)) => return CodexMcpOutcome::LeftAlone { reason, command },
            Ok(None) => {}
            Err(error) => return failed(format!("{error:#}")),
        }
    }
    if entry
        .as_ref()
        .is_some_and(|entry| !codex_entry_is_bare(entry))
    {
        let at = repointed_from
            .as_ref()
            .map(|c| format!(" points at {c} and"))
            .unwrap_or_default();
        return CodexMcpOutcome::LeftAlone {
            reason: format!("it{at} has settings that `codex mcp add` would drop"),
            command,
        };
    }
    if entry.is_some()
        && repointed_from
            .as_deref()
            .is_none_or(|path| !is_engine_command(path))
    {
        return CodexMcpOutcome::LeftAlone {
            reason: "the name is held by a different MCP server".to_string(),
            command,
        };
    }
    // No backup, no write: the add can drop the user's comments.
    let backup = match config.map(backup_codex_config).transpose() {
        Ok(backup) => backup.flatten(),
        Err(reason) => return failed(reason),
    };
    match run_with_timeout(
        codex,
        &["mcp", "add", MCP_SERVER_NAME, "--", binary],
        timeout,
    ) {
        Ok(run) if run.success => {}
        Ok(run) => return failed(format!("`codex mcp add` failed: {}", codex_detail(&run))),
        Err(reason) => return failed(reason),
    }

    // Read it back: "Added" on stdout is not proof the entry names this binary. From here
    // on the config may already be rewritten, so a failure keeps the backup receipt.
    let unverified = |reason: String| CodexMcpOutcome::Unverified {
        reason,
        backup: backup.clone(),
        command: command.clone(),
    };
    let check = match run_with_timeout(codex, &get_args, timeout) {
        Ok(run) if run.success => run,
        Ok(run) => {
            return unverified(format!(
                "`codex mcp get` after the add failed: {}",
                codex_detail(&run)
            ))
        }
        Err(reason) => return unverified(reason),
    };
    let confirmed =
        first_json(&check.stdout, |v| v["name"] == MCP_SERVER_NAME).is_some_and(|entry| {
            entry["enabled"] == true
                && codex_entry_command(&entry).as_deref() == Some(binary)
                && mcp_launch_args(&entry["transport"]["args"])
        });
    if !confirmed {
        return unverified(
            "Codex did not report an enabled stdio invocation for this binary after the add"
                .to_string(),
        );
    }
    CodexMcpOutcome::Registered {
        repointed_from,
        backup,
    }
}

/// The lines the Codex step prints.
fn codex_step_text(outcome: &CodexMcpOutcome) -> String {
    match outcome {
        CodexMcpOutcome::Registered {
            repointed_from,
            backup,
        } => {
            let was = repointed_from
                .as_ref()
                .map(|old| format!(" (was {old})"))
                .unwrap_or_default();
            let kept = backup
                .as_ref()
                .map(|b| format!("\n  Codex: previous config saved to {}", b.display()))
                .unwrap_or_default();
            format!("  Codex: registered via `codex mcp add`{was}{kept}\n")
        }
        CodexMcpOutcome::AlreadyCurrent => "  Codex: already registered\n".to_string(),
        CodexMcpOutcome::Disabled => {
            "  Codex: MCP server disabled in Codex config, skipped\n".to_string()
        }
        CodexMcpOutcome::LeftAlone { reason, command } => {
            format!("  Codex: existing entry left alone; {reason}. To repoint it:\n    {command}\n")
        }
        CodexMcpOutcome::Unverified {
            reason,
            backup,
            command,
        } => {
            let kept = backup
                .as_ref()
                .map(|b| format!("\n  Codex: previous config saved to {}", b.display()))
                .unwrap_or_default();
            format!(
                "  Codex: added, but not confirmed ({reason}). Check with `codex mcp get {MCP_SERVER_NAME}`, or run:\n    {command}{kept}\n"
            )
        }
        CodexMcpOutcome::Failed { reason, command } => {
            format!("  Codex: not registered ({reason}). Run it yourself:\n    {command}\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_binary_path_is_the_stable_name_not_the_symlink_target() {
        let dir = tempfile::tempdir().unwrap();
        let versioned = dir.path().join("versions/1/csr-engine");
        std::fs::create_dir_all(versioned.parent().unwrap()).unwrap();
        std::fs::write(&versioned, "#!/bin/sh\n").unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(&versioned, bin.join("csr-engine")).unwrap();
        let running = versioned.canonicalize().unwrap();
        let cwd = dir.path();

        // invoked by name from PATH
        let by_name = stable_engine_path(
            Some("csr-engine".as_ref()),
            cwd,
            Some(bin.as_os_str()),
            &running,
        );
        assert_eq!(by_name, bin.join("csr-engine"));
        // invoked by an absolute path
        let by_path = stable_engine_path(
            Some(bin.join("csr-engine").as_os_str()),
            cwd,
            None,
            &running,
        );
        assert_eq!(by_path, bin.join("csr-engine"));
        // invoked by a relative path
        let relative = stable_engine_path(Some("bin/csr-engine".as_ref()), cwd, None, &running);
        assert_eq!(relative, bin.join("csr-engine"));

        // A relative PATH entry means "relative to where the user stood": launchd
        // cannot resolve that, so the stored path is made absolute against cwd.
        let relative_entry = stable_engine_path(
            Some("csr-engine".as_ref()),
            cwd,
            Some(std::ffi::OsStr::new("bin")),
            &running,
        );
        assert_eq!(relative_entry, bin.join("csr-engine"));
        let dotted_entry = stable_engine_path(
            Some("csr-engine".as_ref()),
            cwd,
            Some(std::ffi::OsStr::new("./bin")),
            &running,
        );
        assert_eq!(dotted_entry, bin.join("csr-engine"));
        // never a relative path in the plist, whatever the inputs
        let from_relative_cwd = stable_engine_path(
            Some("csr-engine".as_ref()),
            Path::new("."),
            Some(std::ffi::OsStr::new("bin")),
            &running,
        );
        assert!(from_relative_cwd.is_absolute(), "{from_relative_cwd:?}");

        // A different file on PATH (a shim) is not this binary: the running one wins.
        let shim_dir = dir.path().join("shim");
        std::fs::create_dir_all(&shim_dir).unwrap();
        std::fs::write(shim_dir.join("csr-engine"), "#!/usr/bin/env node\n").unwrap();
        let shim = stable_engine_path(
            Some("csr-engine".as_ref()),
            cwd,
            Some(shim_dir.as_os_str()),
            &running,
        );
        assert_eq!(shim, running);
        // nothing to go on
        assert_eq!(stable_engine_path(None, cwd, None, &running), running);
    }
}
