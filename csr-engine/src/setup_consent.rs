//! Setup step 7: the dreaming consent, asked once.
//!
//! The question can come up in three places: `install.sh`'s "Run setup now?" prompt (which
//! discloses dreams and `claude -p`), this step, and the in-session "CSR setup 1/2 Dreams" card.
//! A yes at the installer reaches here as `CSR_DREAMS_CONSENT=yes`, so setup does not ask again,
//! and setup's answer is written where the card looks, so the card does not ask again either.
//!
//! What each reader sees for a "yes" (installer, or `y` here):
//! - the dreamer reads the `dream_consent` meta row (`dream_cadence::consent_declined`): granted;
//! - the card reads the machine row `setup:answer:dreams` in the companion store: present, so the
//!   step is not due;
//! - the pane reads `dreams_on` from `~/.claude/settings.json`, which is on unless the plugin's
//!   `dreams` option was set to false: on.
//!
//! A decline also switches off the vendor readers and leaves a pending answer for the Claude
//! plugin to apply to its own config. A silent default leaves the card to ask.

use std::io::{BufRead, IsTerminal};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::json;

use crate::bridge::instructions::{self, Targets};
use crate::bridge::{duck_setting, handoff_config, item::Provider, scope, setup_vendors};
use crate::companion::paths::Paths;
use crate::companion::store::{self, Store, MACHINE};
use crate::daemon::dream_cadence;
use crate::dream::policy::{self, EffortTier, NightEstimate};
use crate::storage::Storage;

/// The card's answer row for the dreams step.
pub(crate) const CARD_ANSWER_KEY: &str = "setup:answer:dreams";
const AUTO_HANDOFF_CONSENT: &str = "CSR_AUTO_HANDOFF_CONSENT";
const BRIDGE_CONSENT: &str = "CSR_BRIDGE_CONSENT";
const BRIDGE_CONSENT_VENDORS: &str = "CSR_BRIDGE_CONSENT_VENDORS";
const AGY_MIRROR_NOTICE: &str = "  The daemon keeps local scrubbed copies of Antigravity (agy) sessions by default. CSR_NO_MIRROR=1 stops transcript mirroring when passed to setup.";

/// Variables of one setup run that must not be copied to the daemon.
pub(super) const SETUP_ONLY_ENV: [&str; 9] = [
    "CSR_AUTO_SETUP",
    "CSR_SKIP_SETUP",
    "CSR_NO_DAEMON",
    "CSR_DREAMS_CONSENT",
    "CSR_MODEL_LIMITS_CONSENT",
    AUTO_HANDOFF_CONSENT,
    BRIDGE_CONSENT,
    BRIDGE_CONSENT_VENDORS,
    "CSR_INSTALL_DIR",
];

/// What `CSR_DREAMS_CONSENT` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Preset {
    Yes,
    No,
    /// Not set, empty, or not a word this step knows: behave as if it were not set.
    Unset,
}

/// `yes`/`1`/`true` and `no`/`0`/`false`, any case, around which spaces do not matter.
pub(crate) fn parse_preset(value: Option<&str>) -> Preset {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("yes" | "1" | "true") => Preset::Yes,
        Some("no" | "0" | "false") => Preset::No,
        _ => Preset::Unset,
    }
}

/// Who made the decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Basis {
    /// `CSR_DREAMS_CONSENT`, set by the installer after its disclosure prompt.
    Installer,
    /// The person answered the question in this step.
    Asked,
    /// Nobody was asked: no tty and no preset. The documented default.
    Default,
    /// A decline recorded by an earlier setup, kept: an upgrade that answers the installer's
    /// yes, or a run with no one to ask, does not turn dreams back on.
    Kept,
}

/// A yes nobody gave at this step's own question (the installer's, or the silent default) does
/// not undo a decline an earlier setup recorded. Only the question asked here can.
pub(crate) fn keep_decline(plan: Plan, declined_before: bool) -> Plan {
    match plan {
        Plan::Decided(true, Basis::Installer | Basis::Default) if declined_before => {
            Plan::Decided(false, Basis::Kept)
        }
        other => other,
    }
}

/// One decision: the answer, who gave it, and whether the question has to be asked now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    Decided(bool, Basis),
    Ask,
}

/// The pure part: what to do given the preset and whether this run may prompt.
pub(crate) fn plan(preset: Preset, interactive: bool) -> Plan {
    match preset {
        Preset::Yes => Plan::Decided(true, Basis::Installer),
        Preset::No => Plan::Decided(false, Basis::Installer),
        Preset::Unset if interactive => Plan::Ask,
        Preset::Unset => Plan::Decided(true, Basis::Default),
    }
}

/// Does this decision close the card's question? A silent default is not an answer.
pub(crate) fn closes_the_card(_granted: bool, basis: Basis) -> bool {
    basis != Basis::Default
}

/// Is this run allowed to ask an interactive question? `CSR_AUTO_SETUP=1`
/// (the installer's automation path) and a non-tty stdin both mean "take the
/// default without prompting". `CSR_SKIP_SETUP` belongs to `install.sh` and
/// is never reached here — if it were set, setup would not be running.
pub(crate) fn interactive() -> bool {
    if std::env::var("CSR_AUTO_SETUP")
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
    {
        return false;
    }
    std::io::stdin().is_terminal()
}

/// Preserve manual choices on yes, and remember whether setup has a config change to apply.
pub(crate) fn record_dreams_answer(
    store: &Store,
    granted: bool,
    basis: Basis,
    now_ms: u64,
) -> Result<bool> {
    let mut answer = json!({"value":granted,"at":now_ms,"from":"setup"});
    if !granted {
        answer["applied"] = json!(false);
    }
    if basis == Basis::Default {
        return Ok(false);
    }
    if basis == Basis::Kept {
        return store.insert_if_missing(MACHINE, CARD_ANSWER_KEY, &answer);
    }
    let previous = store.get(MACHINE, CARD_ANSWER_KEY)?;
    if let Some(previous) = previous {
        let setup_no = previous["from"] == "setup" && previous["value"] == false;
        if granted && !setup_no {
            return Ok(false);
        }
        if previous["from"] == "setup" && previous["restore"] == true {
            answer["restore"] = json!(true);
            answer["applied"] = json!(false);
        }
    }
    store.set(MACHINE, CARD_ANSWER_KEY, &answer)?;
    Ok(true)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The estimate + toggle screen. Returns the recorded decision.
///
/// Honesty rules: the number shown is computed from the measured candidate
/// count in the corpus and the configured tier, it is labelled an estimate
/// and states its assumptions, and it is printed BEFORE the question. A
/// non-interactive run takes the documented default (ON) and says so rather
/// than silently assuming consent.
pub(super) fn dreaming_consent_step(storage: &Storage) -> Result<bool> {
    let preset = parse_preset(std::env::var("CSR_DREAMS_CONSENT").ok().as_deref());
    let paths = Paths::from_env();
    let card_store = Store::at(store::default_path());
    let plan = keep_decline(
        plan(preset, interactive()),
        dream_cadence::consent_declined(storage),
    );
    consent_step(
        storage,
        &card_store,
        &paths,
        plan,
        &mut ask_yes_default_yes,
        &mut |provider, on| super::hosts::set_dreams_reader_hook(&paths, provider, on),
        &mut |line| eprintln!("  {line}"),
    )
}

/// The effects of [`dreaming_consent_step`], with the stores, paths and host calls passed in.
fn consent_step(
    storage: &Storage,
    card_store: &Store,
    paths: &Paths,
    plan: Plan,
    ask: &mut dyn FnMut(&str) -> bool,
    update_reader: &mut dyn FnMut(Provider, bool) -> Result<()>,
    warn: &mut dyn FnMut(&str),
) -> Result<bool> {
    let tier = policy::effort_tier();
    let estimate = night_estimate(storage, tier);

    eprintln!("[7/8] Dreaming (overnight review of your open work)");
    eprintln!("  While Claude Code is idle, CSR re-checks open todos and blockers");
    eprintln!("  against the code as it stands now, and writes what it can prove.");
    eprintln!("  What-if questions use your agent's own plan. Declining Dreams stops live looks in Claude Code, Codex and agy as well as night passes.");
    eprintln!("  Cost: {}", estimate.label(tier));
    eprintln!(
        "  Effort tier '{}' ({} reasoning, up to {} episodes per pass) — change with CSR_DREAM_EFFORT=less|balanced|max.",
        tier.as_str(),
        tier.reasoning_effort(),
        tier.episodes_per_pass(),
    );

    let (granted, basis) = match plan {
        Plan::Decided(granted, basis) => (granted, basis),
        Plan::Ask => (ask("  Enable dreaming? [Y/n] "), Basis::Asked),
    };
    match (granted, basis) {
        (true, Basis::Installer) => eprintln!(
            "  Dreaming: on (you agreed at the installer prompt). CSR_NO_DREAMING=1 turns it off; an installed daemon sees it only after setup runs again with it set."
        ),
        (false, Basis::Installer) => eprintln!(
            "  Dreaming: off (you declined at the installer prompt). Night passes and live looks are off."
        ),
        (_, Basis::Default) => {
            eprintln!("  Non-interactive run — keeping the default (enabled).")
        }
        (_, Basis::Kept) => eprintln!(
            "  Dreaming: night passes stay off (you declined them before). Run `csr-engine setup` in a terminal to turn them on."
        ),
        _ => {}
    }

    dream_cadence::record_consent(storage, granted)?;
    if !matches!(basis, Basis::Installer | Basis::Kept) {
        if granted {
            eprintln!("  Dreaming enabled. Turn it off with CSR_NO_DREAMING=1; an installed daemon sees it only after setup runs again with it set.");
        } else {
            eprintln!("  Dreaming declined. Night passes and live looks are off.");
        }
    }
    let wrote_answer = if closes_the_card(granted, basis) {
        // The card's step is answered, so it does not ask again. Never fails setup.
        match record_dreams_answer(card_store, granted, basis, now_ms()) {
            Ok(wrote) => wrote,
            Err(error) => {
                warn(&format!(
                    "Warning: could not save the answer for the in-session Dreams card: {error}"
                ));
                false
            }
        }
    } else {
        false
    };
    // A kept decline migrates the old daemon-only choice once. After that the agent switches
    // belong to the person, even if the daemon still keeps the original decline.
    let carried = basis == Basis::Kept;
    if matches!(basis, Basis::Asked | Basis::Installer) || (carried && wrote_answer) {
        if let Err(error) =
            super::hosts::apply_dreams_consent(paths, granted, carried, update_reader)
        {
            warn(&format!("Warning: {error:#}. Setup will continue."));
        }
    }
    Ok(granted)
}

/// Step 7's questions: dreaming, the pane's model limits (macOS), and the live bridge.
pub(super) fn consent_steps(storage: &Storage) -> Result<()> {
    eprintln!("{AGY_MIRROR_NOTICE}");
    let dreams = dreaming_consent_step(storage)?;
    let keep = crate::companion::private::default_root();
    let is_interactive = interactive();
    if dreams {
        let mut ask = |prompt: &str| ask_yes_default_yes(&format!("  {prompt}"));
        let ask: Option<&mut dyn FnMut(&str) -> bool> =
            if is_interactive { Some(&mut ask) } else { None };
        let mut say = |line: &str| eprintln!("  {line}");
        if let Err(error) = duck_setting::setup_step(&keep, None, ask, &mut say) {
            eprintln!("  Warning: could not record that answer: {error}");
        }
    }
    if cfg!(target_os = "macos") {
        model_limits_step(
            &keep,
            parse_preset(std::env::var("CSR_MODEL_LIMITS_CONSENT").ok().as_deref()),
            is_interactive,
            &mut ask_yes_default_no,
        );
    }
    let home = dirs::home_dir();
    let vendors = home
        .as_deref()
        .map(scope::installed_vendors)
        .unwrap_or_default()
        .into_iter()
        .filter(|v| scope::host_setup_enabled(*v))
        .collect::<Vec<_>>();
    let before = scope::consent_state(&keep);
    // The first question defaults to yes ("[Y/n]"); adding vendors later stays "[y/N]".
    let bridge_on = bridge_step_with_vendors(
        &keep,
        &vendors,
        parse_preset(std::env::var(BRIDGE_CONSENT).ok().as_deref()),
        std::env::var(BRIDGE_CONSENT_VENDORS).ok().as_deref(),
        is_interactive,
        &mut |prompt| {
            if prompt.contains("[Y/n]") {
                ask_yes_default_yes(prompt)
            } else {
                ask_yes_default_no(prompt)
            }
        },
    );
    if bridge_on == Some(true) {
        let _ = crate::bridge::kits::ensure_plain(&keep);
        if let Err(error) = auto_handoff_step(
            &keep,
            parse_preset(std::env::var(AUTO_HANDOFF_CONSENT).ok().as_deref()),
            is_interactive,
            &mut |prompt, current| {
                if current {
                    ask_yes_default_yes(prompt)
                } else {
                    ask_yes_default_no(prompt)
                }
            },
        ) {
            eprintln!("  Warning: could not record the auto lead hand-off answer: {error:#}");
        }
        if let (Some(h), Ok(exe)) = (home.as_deref(), std::env::current_exe()) {
            let approved = scope::consented_vendors(&keep);
            let detected_and_approved: Vec<_> = vendors
                .into_iter()
                .filter(|v| approved.contains(v))
                .collect();
            if !scope::kill_switched() {
                setup_vendors::install(h, &exe, &detected_and_approved);
            }
        }
    }
    // The block follows the answer: written for consented providers, removed once it is off.
    // An unanswered bridge (None) is left alone.
    if bridge_on.is_some() {
        let place = home.as_deref().map(|home| {
            let mut place = BridgeFiles::resolve(home);
            if !scope::host_setup_enabled(Provider::Codex) {
                place.targets.codex.clear();
            }
            if !scope::host_setup_enabled(Provider::Agy) {
                place.targets.agy.clear();
            }
            place
        });
        sync_and_notice(&keep, place.as_ref(), before, &mut |line| {
            eprintln!("  {line}")
        });
    }
    Ok(())
}

/// Where turning the bridge on writes, under one home: the vendor hook and MCP files
/// (`setup_vendors::install`) and the instruction files (`instructions::sync`).
pub(crate) struct BridgeFiles {
    pub home: PathBuf,
    pub codex_dir: PathBuf,
    pub targets: Targets,
}

/// The files turning the bridge on writes, by kind, from the writers' own path functions.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Written {
    pub hooks: Vec<PathBuf>,
    pub mcp: Vec<PathBuf>,
    pub blocks: Vec<PathBuf>,
}

impl Written {
    pub(crate) fn all(&self) -> impl Iterator<Item = &PathBuf> {
        self.hooks.iter().chain(&self.mcp).chain(&self.blocks)
    }
}

impl BridgeFiles {
    /// The real locations: `$CODEX_HOME` (else `~/.codex`), `~/.gemini/config`, the instruction files.
    pub(crate) fn resolve(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            codex_dir: crate::hooks::install_codex::codex_home(home),
            targets: Targets::resolve(home),
        }
    }

    /// What turning the bridge on for `vendors` writes. Claude Code gets no new hook entries.
    pub(crate) fn written(&self, vendors: &[Provider]) -> Written {
        Written {
            hooks: setup_vendors::hook_files(&self.home, &self.codex_dir, vendors),
            mcp: setup_vendors::mcp_files(&self.home, vendors),
            blocks: self.targets.write_files(vendors),
        }
    }
}

/// The default-on notice, 3 lines: what the bridge does, every file it writes (one
/// comma-separated line), how to turn it off. Setup prints it when a first answer (or no answer)
/// turned the bridge on; `install.sh` shows it on its first screen.
pub(crate) fn default_on_notice(written: &Written) -> [String; 3] {
    let mut kinds = Vec::new();
    if !written.hooks.is_empty() {
        kinds.push("CSR hooks");
    }
    if !written.mcp.is_empty() {
        kinds.push("an MCP server entry");
        kinds.extend(["agy permission settings", "a receipt", "a lock file"]);
    }
    if !written.blocks.is_empty() {
        kinds.push("a marked csr:bridge block");
    }
    let names: Vec<String> = written.all().map(|f| f.display().to_string()).collect();
    let line = match kinds.as_slice() {
        [] => "It writes no agent file: no Claude Code, Codex or agy was found.".to_string(),
        [one] => format!("It writes {one} into: {}.", names.join(", ")),
        [head @ .., last] => format!(
            "It writes {} and {last} into: {}.",
            head.join(", "),
            names.join(", ")
        ),
    };
    [
        "Live bridge: on by default. Your Claude Code, Codex and agy sessions in one repo share notes: summaries, diffs, file contents, transcript excerpts and tool output, secrets scrubbed first.".to_string(),
        line,
        "Turn it off with `csr-engine companion bridge off` (or CSR_NO_BRIDGE=1).".to_string(),
    ]
}

/// Make the instruction files follow `bridge.json`, then print the default-on notice when this run
/// turned a never-answered bridge on. With no home (`place` is `None`) nothing is written, and
/// the notice names no file.
pub(crate) fn sync_and_notice(
    keep: &Path,
    place: Option<&BridgeFiles>,
    before: Option<bool>,
    out: &mut dyn FnMut(&str),
) {
    if let Some(place) = place {
        instructions::sync_in(keep, &place.targets, |notice| out(notice));
    }
    if before.is_none() && scope::is_enabled(keep) {
        let written = place
            .map(|p| p.written(&scope::consented_vendors(keep)))
            .unwrap_or_default();
        for line in default_on_notice(&written) {
            out(&line);
        }
    }
}

/// On unless a person says no (or `CSR_NO_BRIDGE` is set) on the first run; an answer on file is kept.
/// An affirmative answer covers the named vendors.
pub(crate) fn bridge_step_with_vendors(
    keep: &std::path::Path,
    vendors: &[Provider],
    preset: Preset,
    installer_vendors: Option<&str>,
    interactive: bool,
    ask: &mut dyn FnMut(&str) -> bool,
) -> Option<bool> {
    eprintln!("      Live bridge across agents (optional)");
    let installer_vendors = installer_vendors.filter(|_| preset != Preset::Unset);
    let shown_by_installer = |vendor: &Provider| {
        installer_vendors.is_some_and(|names| names.split(',').any(|name| name == vendor.as_str()))
    };
    if let Some(on) = scope::consent_state(keep) {
        eprintln!(
            "  Live bridge: {} (answered before). Run `csr-engine companion bridge {}` to change it.",
            if on { "on" } else { "off" },
            if on { "off" } else { "on" }
        );
        if on {
            if let Err(error) = handoff_config::ensure_default(keep) {
                eprintln!(
                    "  Warning: could not create the default bridge configuration. {error:#}"
                );
            }
            let mut approved = scope::consented_vendors(keep);
            let pending = setup_vendors::pending(vendors, &approved);
            if !pending.is_empty() {
                setup_vendors::queue_notice(keep, &pending);
                let additions = if installer_vendors.is_some() {
                    let unnamed: Vec<_> = pending
                        .iter()
                        .copied()
                        .filter(|v| !shown_by_installer(v))
                        .collect();
                    if !unnamed.is_empty() {
                        eprintln!("  {}", setup_vendors::pending_notice(&unnamed));
                    } else if preset == Preset::No {
                        eprintln!("  Vendor approval stays pending. Run `csr-engine companion bridge on` to approve.");
                    }
                    pending
                        .into_iter()
                        .filter(|v| preset == Preset::Yes && shown_by_installer(v))
                        .collect()
                } else if interactive {
                    print_bridge_disclosure(&pending);
                    if ask("  Add these vendors to the live bridge? [y/N] ") {
                        pending
                    } else {
                        eprintln!("  Vendor approval stays pending. Run `csr-engine companion bridge on` to approve.");
                        Vec::new()
                    }
                } else {
                    eprintln!("  {}", setup_vendors::pending_notice(&pending));
                    Vec::new()
                };
                if !additions.is_empty() {
                    approved.extend(additions);
                    let from = if installer_vendors.is_some() {
                        "installer"
                    } else {
                        "setup"
                    };
                    if let Err(error) = scope::set_enabled(keep, true, from, &approved) {
                        eprintln!("  Warning: could not record the live bridge answer. {error:#}");
                    }
                }
            }
        }
        return Some(on);
    }
    // Never answered. `CSR_NO_BRIDGE` at setup is a no that sticks: recorded off, no vendor
    // config and no `bridge.toml` written, so a later run without it does not turn it on.
    if scope::kill_switched() {
        return match scope::set_enabled(keep, false, "kill_switch", &[]) {
            Ok(()) => {
                eprintln!("  Live bridge: off (CSR_NO_BRIDGE is set). Run `csr-engine companion bridge on` to turn it on.");
                Some(false)
            }
            Err(error) => {
                eprintln!("  Warning: could not record the live bridge answer. {error:#}");
                None
            }
        };
    }
    let (on, from) = match preset {
        Preset::Yes => {
            if installer_vendors.is_none() {
                print_bridge_disclosure(vendors);
            }
            (true, "installer")
        }
        Preset::No => (false, "installer"),
        // Nobody to ask: the default is on. Setup prints the notice with the files it wrote.
        Preset::Unset if !interactive => (true, "default"),
        Preset::Unset => {
            print_bridge_disclosure(vendors);
            (
                ask("  The live bridge is on by default. Keep it on? [Y/n] "),
                "setup",
            )
        }
    };
    let named: Vec<_> = vendors
        .iter()
        .copied()
        .filter(|v| installer_vendors.is_none() || shown_by_installer(v))
        .collect();
    match scope::set_enabled(keep, on, from, &named) {
        Ok(()) if on => {
            // The 3-line notice with the off command follows (`sync_and_notice`).
            eprintln!("  Live bridge: on.");
            let pending = setup_vendors::pending(vendors, &named);
            if !pending.is_empty() {
                eprintln!("  {}", setup_vendors::pending_notice(&pending));
                setup_vendors::queue_notice(keep, &pending);
            }
        }
        Ok(()) => eprintln!("  Live bridge: off."),
        Err(error) => {
            eprintln!("  Warning: could not record the live bridge answer. {error:#}");
            return None;
        }
    }
    Some(on)
}

fn print_bridge_disclosure(vendors: &[Provider]) {
    eprintln!("  {}", setup_vendors::DISCLOSURE);
    eprintln!(
        "  Receiving vendors: {}.",
        scope::vendor_disclosure(vendors)
    );
    eprintln!("  {}", setup_vendors::SCRUB_NOTICE);
}

/// Shell installer protocol. Pair the disclosure with the exact vendor IDs it shows.
pub(crate) fn installer_bridge_prompt(
    keep: &std::path::Path,
    vendors: &[Provider],
) -> Option<String> {
    let place = dirs::home_dir().map(|home| BridgeFiles::resolve(&home));
    installer_bridge_prompt_in(keep, vendors, place.as_ref())
}

/// [`installer_bridge_prompt`] with explicit file locations. `initial|<ids>` carries the
/// default-on notice (shown on the installer's first screen); `add|<ids>` the vendor disclosure.
/// Nothing when `CSR_NO_BRIDGE` is set: setup records off and the installer asks nothing.
pub(crate) fn installer_bridge_prompt_in(
    keep: &std::path::Path,
    vendors: &[Provider],
    place: Option<&BridgeFiles>,
) -> Option<String> {
    if scope::kill_switched() {
        return None;
    }
    let ids = |named: &[Provider]| {
        named
            .iter()
            .map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(",")
    };
    match scope::consent_state(keep) {
        Some(false) => None,
        Some(true) => {
            let pending = setup_vendors::pending(vendors, &scope::consented_vendors(keep));
            if pending.is_empty() {
                return None;
            }
            Some(format!(
                "add|{}\n  {}\n  Receiving vendors: {}.\n  {}",
                ids(&pending),
                setup_vendors::DISCLOSURE,
                scope::vendor_disclosure(&pending),
                setup_vendors::SCRUB_NOTICE,
            ))
        }
        None => {
            let files = place.map(|p| p.written(vendors)).unwrap_or_default();
            let [what, written, off] = default_on_notice(&files);
            Some(format!(
                "initial|{}\n  {what}\n  {written}\n  {off}",
                ids(vendors)
            ))
        }
    }
}

fn auto_handoff_step(
    keep: &std::path::Path,
    preset: Preset,
    interactive: bool,
    ask: &mut dyn FnMut(&str, bool) -> bool,
) -> Result<()> {
    use crate::bridge::handoff_config;
    let on = match preset {
        Preset::Yes => true,
        Preset::No => false,
        Preset::Unset if !interactive => return Ok(()),
        Preset::Unset => {
            let current = handoff_config::defaults(keep)?.auto_handoff;
            let (state, choices) = if current {
                ("on", "Y/n")
            } else {
                ("off", "y/N")
            };
            ask(
                &format!(
                    "  Move the lead to another agent automatically, for example when weekly allowance runs low or the lead is unavailable? (on by default) Current setting: {state}. [{choices}] "
                ),
                current,
            )
        }
    };
    handoff_config::set(keep, on)
}

/// Asks once whether the pane may show Claude's per-model weekly limits (Fable's share), which
/// means reading Claude Code's login token from the Keychain (`companion/claude_quota.rs`).
/// Off unless a person says yes. `curl | sh` gives setup no terminal, so `install.sh` asks the
/// question itself and passes the answer as `CSR_MODEL_LIMITS_CONSENT`. An answer already on
/// file is kept, never asked again. Returns the answer now on file, if any. A switch that cannot
/// be written never fails setup.
fn model_limits_step(
    keep: &std::path::Path,
    preset: Preset,
    interactive: bool,
    ask: &mut dyn FnMut(&str) -> bool,
) -> Option<bool> {
    use crate::companion::claude_quota::SWITCH;
    let file = keep.join(SWITCH);
    eprintln!("      Model limits on the pane (optional)");
    if let Some(on) = crate::companion::paths::read_json(&file)["on"].as_bool() {
        eprintln!(
            "  Model limits: {} (answered before). Delete {} and run setup again to change it.",
            if on { "on" } else { "off" },
            file.display()
        );
        return Some(on);
    }
    let (on, from) = match preset {
        Preset::Yes => (true, "installer"),
        Preset::No => (false, "installer"),
        Preset::Unset if !interactive => {
            eprintln!("  Model limits: off. Run `csr-engine setup` in a terminal to be asked.");
            return None;
        }
        Preset::Unset => {
            eprintln!(
                "  The pane can show each Claude model's own weekly limit (Fable's share), as /usage does."
            );
            eprintln!(
                "  To read it, CSR takes Claude Code's login token from your Keychain and asks"
            );
            eprintln!(
                "  Anthropic's usage endpoint every 5 minutes. The token is never stored or logged."
            );
            (ask("  Show model limits? [y/N] "), "setup")
        }
    };
    let answer = json!({ "on": on, "at": now_ms(), "from": from });
    let written =
        std::fs::create_dir_all(keep).and_then(|()| std::fs::write(&file, answer.to_string()));
    match written {
        Ok(()) if on => eprintln!("  Model limits: on. CSR_NO_CLAUDE_QUOTA=1 turns them off."),
        Ok(()) => eprintln!("  Model limits: off."),
        Err(error) => eprintln!("  Warning: could not record the model limits answer: {error}"),
    }
    Some(on)
}

/// Read one line; only an explicit "y"/"yes" says yes.
fn ask_yes_default_no(prompt: &str) -> bool {
    eprint!("{prompt}");
    use std::io::Write;
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().lock().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// The per-night estimate for `tier`, from the corpus's measured candidate
/// count and the configured cadence/budget.
fn night_estimate(storage: &Storage, tier: EffortTier) -> NightEstimate {
    policy::estimate_night(
        crate::dream::threads::count_candidate_episodes(storage),
        tier,
        policy::budget_cap(tier),
        dream_cadence::interval_secs(),
    )
}

/// Read one line; anything but an explicit "n"/"no" keeps the default (yes).
fn ask_yes_default_yes(prompt: &str) -> bool {
    eprint!("{prompt}");
    use std::io::Write;
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().lock().read_line(&mut answer).is_err() {
        return true;
    }
    !matches!(answer.trim().to_ascii_lowercase().as_str(), "n" | "no")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempstore() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::companion::paths::Paths::new(dir.path().to_path_buf());
        let store = Store::at(paths.keep.join("companion.db"));
        (dir, store)
    }

    fn fixture_step(
        storage: &Storage,
        store: &Store,
        dir: &tempfile::TempDir,
        plan: Plan,
        ask: &mut dyn FnMut(&str) -> bool,
    ) -> Result<bool> {
        let paths = crate::companion::paths::Paths::new(dir.path().to_path_buf());
        consent_step(
            storage,
            store,
            &paths,
            plan,
            ask,
            &mut |_, _| Ok(()),
            &mut |_| {},
        )
    }

    // ── what CSR_DREAMS_CONSENT means (pure) ──

    #[test]
    fn the_preset_reads_yes_no_and_ignores_anything_else() {
        for yes in ["yes", "YES", " Yes ", "1", "true", "True"] {
            assert_eq!(parse_preset(Some(yes)), Preset::Yes, "{yes:?}");
        }
        for no in ["no", "NO", " no\n", "0", "false", "False"] {
            assert_eq!(parse_preset(Some(no)), Preset::No, "{no:?}");
        }
        for other in ["", "  ", "maybe", "2", "y", "n"] {
            assert_eq!(parse_preset(Some(other)), Preset::Unset, "{other:?}");
        }
        assert_eq!(parse_preset(None), Preset::Unset);
    }

    #[test]
    fn the_decision_table() {
        // The installer's answer is final: no question, interactive or not.
        for interactive in [true, false] {
            assert_eq!(
                plan(Preset::Yes, interactive),
                Plan::Decided(true, Basis::Installer)
            );
            assert_eq!(
                plan(Preset::No, interactive),
                Plan::Decided(false, Basis::Installer)
            );
        }
        // Not set: ask when a person is there, else the documented default.
        assert_eq!(plan(Preset::Unset, true), Plan::Ask);
        assert_eq!(
            plan(Preset::Unset, false),
            Plan::Decided(true, Basis::Default)
        );
    }

    #[test]
    fn an_earlier_decline_survives_the_installers_yes_and_the_default_but_not_a_question() {
        let kept = Plan::Decided(false, Basis::Kept);
        assert_eq!(keep_decline(plan(Preset::Yes, true), true), kept);
        assert_eq!(keep_decline(plan(Preset::Unset, false), true), kept);
        assert_eq!(keep_decline(plan(Preset::Unset, true), true), Plan::Ask);
        assert_eq!(
            keep_decline(plan(Preset::No, false), true),
            Plan::Decided(false, Basis::Installer)
        );
        // With no decline on record nothing changes.
        for (preset, interactive) in [(Preset::Yes, true), (Preset::Unset, false)] {
            let p = plan(preset, interactive);
            assert_eq!(keep_decline(p, false), p);
        }
    }

    #[test]
    fn an_upgrade_through_the_installer_keeps_dreams_off_after_a_decline() {
        let storage = Storage::open_memory().unwrap();
        dream_cadence::record_consent(&storage, false).unwrap();
        let (dir, store) = tempstore();
        let p = keep_decline(
            plan(Preset::Yes, false),
            dream_cadence::consent_declined(&storage),
        );
        let granted = fixture_step(&storage, &store, &dir, p, &mut |_| panic!("asked")).unwrap();
        assert!(!granted);
        assert!(dream_cadence::consent_declined(&storage));
        assert_eq!(
            store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap()["value"],
            false
        );
        let paths = crate::companion::paths::Paths::new(dir.path().to_path_buf());
        for provider in [Provider::Codex, Provider::Agy] {
            assert!(!crate::companion::neon::native::enabled(&paths, provider));
        }
    }

    #[test]
    fn an_answer_from_a_person_or_a_kept_decline_closes_the_card() {
        assert!(closes_the_card(true, Basis::Installer));
        assert!(closes_the_card(true, Basis::Asked));
        assert!(!closes_the_card(true, Basis::Default));
        assert!(closes_the_card(false, Basis::Installer));
        assert!(closes_the_card(false, Basis::Asked));
        assert!(closes_the_card(false, Basis::Kept));
        assert!(!closes_the_card(false, Basis::Default));
    }

    // ── the machine row, against a Store in a tempdir ──

    #[test]
    fn the_answer_row_has_the_shape_the_card_writes() {
        let (_dir, store) = tempstore();
        assert!(record_dreams_answer(&store, true, Basis::Asked, 1_700_000_000_123).unwrap());
        let row = store.get(MACHINE, "setup:answer:dreams").unwrap().unwrap();
        assert_eq!(
            row,
            json!({ "value": true, "at": 1_700_000_000_123u64, "from": "setup" })
        );
    }

    #[test]
    fn a_rerun_does_not_overwrite_an_answer_already_there() {
        let (_dir, store) = tempstore();
        store
            .set(
                MACHINE,
                CARD_ANSWER_KEY,
                &json!({ "value": false, "at": 5 }),
            )
            .unwrap();
        assert!(!record_dreams_answer(&store, true, Basis::Asked, 9).unwrap());
        assert_eq!(
            store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap()["value"],
            false,
            "the card's Off survives a setup re-run"
        );
    }

    // ── the whole step: DB consent + machine row, no process env, no real HOME ──

    fn run_step(plan: Plan, answer: bool) -> (Storage, Store, tempfile::TempDir, usize) {
        let storage = Storage::open_memory().unwrap();
        let (dir, store) = tempstore();
        let mut asked = 0usize;
        fixture_step(&storage, &store, &dir, plan, &mut |_| {
            asked += 1;
            answer
        })
        .unwrap();
        (storage, store, dir, asked)
    }

    fn consent_of(storage: &Storage) -> Option<String> {
        storage.get_meta(dream_cadence::META_CONSENT).unwrap()
    }

    #[test]
    fn installer_yes_grants_closes_the_card_and_never_asks() {
        let (storage, store, _dir, asked) = run_step(plan(Preset::Yes, true), false);
        assert_eq!(asked, 0);
        assert_eq!(
            consent_of(&storage).as_deref(),
            Some(dream_cadence::CONSENT_GRANTED)
        );
        assert!(!dream_cadence::consent_declined(&storage));
        let row = store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap();
        assert_eq!(row["value"], true);
        assert_eq!(row["from"], "setup");
    }

    #[test]
    fn installer_no_records_a_decline_without_asking_and_closes_the_card() {
        let (storage, store, _dir, asked) = run_step(plan(Preset::No, true), true);
        assert_eq!(asked, 0);
        assert!(dream_cadence::consent_declined(&storage));
        assert_eq!(
            store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap()["value"],
            false
        );
    }

    #[test]
    fn an_interactive_yes_is_asked_once_granted_and_closes_the_card() {
        let (storage, store, _dir, asked) = run_step(plan(Preset::Unset, true), true);
        assert_eq!(asked, 1);
        assert!(!dream_cadence::consent_declined(&storage));
        assert!(store.get(MACHINE, CARD_ANSWER_KEY).unwrap().is_some());
    }

    #[test]
    fn an_interactive_no_declines_and_closes_the_card() {
        let (storage, store, _dir, asked) = run_step(plan(Preset::Unset, true), false);
        assert_eq!(asked, 1);
        assert!(dream_cadence::consent_declined(&storage));
        assert_eq!(
            store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap()["value"],
            false
        );
    }

    #[test]
    fn an_interactive_yes_reverses_setup_no() {
        let (storage, store, dir, _) = run_step(Plan::Ask, false);
        assert!(fixture_step(&storage, &store, &dir, Plan::Ask, &mut |_| true).unwrap());
        assert_eq!(
            store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap()["value"],
            true
        );
        assert!(!dream_cadence::consent_declined(&storage));
        let paths = Paths::new(dir.path().to_path_buf());
        for provider in [Provider::Codex, Provider::Agy] {
            assert!(crate::companion::neon::native::enabled(&paths, provider));
        }
    }

    #[test]
    fn kept_no_does_not_reapply_but_a_new_explicit_no_does() {
        let (storage, store, dir, _) = run_step(Plan::Ask, false);
        let mut row = store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap();
        row["applied"] = json!(true);
        row["restore"] = json!(false); // the person changed /config after setup
        store.set(MACHINE, CARD_ANSWER_KEY, &row).unwrap();
        fixture_step(
            &storage,
            &store,
            &dir,
            Plan::Decided(false, Basis::Kept),
            &mut |_| panic!("asked"),
        )
        .unwrap();
        assert_eq!(store.get(MACHINE, CARD_ANSWER_KEY).unwrap(), Some(row));
        fixture_step(&storage, &store, &dir, Plan::Ask, &mut |_| false).unwrap();
        assert_eq!(
            store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap()["applied"],
            false
        );
    }

    #[test]
    fn legacy_no_then_card_yes_survives_upgrade_in_all_agents() {
        use crate::companion::{dreams, neon::native, paths::Paths};
        let storage = Storage::open_memory().unwrap();
        let (dir, store) = tempstore();
        let paths = Paths::new(dir.path().to_path_buf());
        // In 10.1.6, no at setup left the live switches on and the card open.
        dream_cadence::record_consent(&storage, false).unwrap();
        let card_yes = json!({"value":true,"at":9});
        store.set(MACHINE, CARD_ANSWER_KEY, &card_yes).unwrap();
        let plan = keep_decline(plan(Preset::Yes, false), true);
        assert!(!consent_step(
            &storage,
            &store,
            &paths,
            plan,
            &mut |_| panic!("asked"),
            &mut |_, _| panic!("changed a reader hook"),
            &mut |_| panic!("warning"),
        )
        .unwrap());
        assert_eq!(store.get(MACHINE, CARD_ANSWER_KEY).unwrap(), Some(card_yes));
        assert!(dreams::dreams_on(&paths));
        assert!(native::enabled(&paths, Provider::Codex));
        assert!(native::enabled(&paths, Provider::Agy));
        assert!(dream_cadence::consent_declined(&storage));
    }

    #[test]
    fn codex_turned_on_in_10_1_6_after_a_no_stays_on_through_the_upgrade() {
        use crate::companion::{neon::native, paths::Paths};
        let storage = Storage::open_memory().unwrap();
        let (dir, store) = tempstore();
        let paths = Paths::new(dir.path().to_path_buf());
        // 10.1.6 kept the no for the night passes only and left no answer for the card.
        dream_cadence::record_consent(&storage, false).unwrap();
        native::set(&paths, Provider::Codex, true).unwrap();
        let mut readers = Vec::new();
        assert!(!consent_step(
            &storage,
            &store,
            &paths,
            keep_decline(plan(Preset::Unset, false), true),
            &mut |_| panic!("asked"),
            &mut |provider, on| {
                readers.push((provider, on));
                Ok(())
            },
            &mut |_| panic!("warning"),
        )
        .unwrap());
        assert!(native::enabled(&paths, Provider::Codex));
        assert!(!native::enabled(&paths, Provider::Agy));
        assert_eq!(readers, [(Provider::Agy, false)]);
        // A new no, said to setup itself, still turns it off.
        fixture_step(&storage, &store, &dir, Plan::Ask, &mut |_| false).unwrap();
        assert!(!native::enabled(&paths, Provider::Codex));
    }

    #[test]
    fn explicit_codex_on_survives_two_kept_declines() {
        use crate::companion::{neon::native, paths::Paths};
        let (storage, store, dir, _) = run_step(Plan::Ask, false);
        let paths = Paths::new(dir.path().to_path_buf());
        assert!(!native::enabled(&paths, Provider::Codex));
        assert!(!native::enabled(&paths, Provider::Agy));
        // The same persisted setting used by setup --what-if codex on.
        native::set(&paths, Provider::Codex, true).unwrap();
        for preset in [Preset::Yes, Preset::Unset] {
            let plan = keep_decline(
                plan(preset, false),
                dream_cadence::consent_declined(&storage),
            );
            assert!(!consent_step(
                &storage,
                &store,
                &paths,
                plan,
                &mut |_| panic!("asked"),
                &mut |_, _| panic!("changed a reader hook"),
                &mut |_| panic!("warning"),
            )
            .unwrap());
            assert!(native::enabled(&paths, Provider::Codex));
            assert!(!native::enabled(&paths, Provider::Agy));
        }
    }

    #[test]
    fn a_reader_hook_write_failure_warns_and_setup_continues() {
        use crate::companion::{neon::native, paths::Paths};
        let storage = Storage::open_memory().unwrap();
        let (dir, store) = tempstore();
        let paths = Paths::new(dir.path().to_path_buf());
        let blocked = dir.path().join("codex-hook.json");
        std::fs::create_dir(&blocked).unwrap();
        let mut warnings = Vec::new();
        let mut attempted = Vec::new();
        let granted = consent_step(
            &storage,
            &store,
            &paths,
            Plan::Ask,
            &mut |_| false,
            &mut |provider, on| {
                attempted.push((provider, on));
                if provider == Provider::Codex {
                    std::fs::write(&blocked, "fixture hook")?;
                }
                Ok(())
            },
            &mut |line| warnings.push(line.to_string()),
        )
        .unwrap();
        assert!(!granted);
        assert!(dream_cadence::consent_declined(&storage));
        assert_eq!(
            store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap()["value"],
            false
        );
        assert!(!native::enabled(&paths, Provider::Codex));
        assert!(!native::enabled(&paths, Provider::Agy));
        assert_eq!(
            attempted,
            [(Provider::Codex, false), (Provider::Agy, false)]
        );
        let warning = warnings.join("\n");
        assert!(warning.contains("Setup will continue"), "{warning}");
        assert!(
            warning.contains("csr-engine setup --what-if codex off"),
            "{warning}"
        );
    }

    #[test]
    fn a_silent_default_records_consent_for_the_dreamer_and_leaves_the_card() {
        let (storage, store, _dir, asked) = run_step(plan(Preset::Unset, false), false);
        assert_eq!(asked, 0);
        assert_eq!(
            consent_of(&storage).as_deref(),
            Some(dream_cadence::CONSENT_GRANTED),
            "a taken default is still recorded, not left ambiguous"
        );
        assert_eq!(store.get(MACHINE, CARD_ANSWER_KEY).unwrap(), None);
    }

    #[test]
    fn a_store_that_cannot_be_written_never_fails_the_step() {
        let storage = Storage::open_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // A file where the store's folder should be: opening the store fails.
        let blocker = dir.path().join("csr-companion");
        std::fs::write(&blocker, "not a folder").unwrap();
        let store = Store::at(blocker.join("companion.db"));
        let granted = fixture_step(
            &storage,
            &store,
            &dir,
            plan(Preset::Yes, false),
            &mut |_| true,
        );
        assert!(granted.unwrap(), "the decision still stands");
        assert!(!dream_cadence::consent_declined(&storage));
    }

    // ── the model limits question ──

    #[test]
    fn model_limits_are_off_unless_a_person_says_yes() {
        use crate::companion::claude_quota::{on, SWITCH};
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("csr-companion");
        let never = &mut |_: &str| -> bool { panic!("asked") };
        let unset = Preset::Unset;
        assert_eq!(model_limits_step(&keep, unset, false, never), None);
        assert!(!keep.join(SWITCH).exists(), "no one asked, nothing written");
        assert!(!on(&keep));

        let mut asked = 0;
        let got = model_limits_step(&keep, unset, true, &mut |_| {
            asked += 1;
            false
        });
        assert_eq!((got, asked), (Some(false), 1));
        assert!(!on(&keep));
        assert_eq!(
            model_limits_step(&keep, Preset::Yes, true, never),
            Some(false),
            "an answer on file is not asked again, and an installer yes does not undo it"
        );

        std::fs::remove_file(keep.join(SWITCH)).unwrap();
        assert_eq!(
            model_limits_step(&keep, unset, true, &mut |_| true),
            Some(true)
        );
        assert!(on(&keep));
    }

    /// `curl | sh` leaves setup without a terminal: the installer's answer is the person's.
    #[test]
    fn the_installer_answer_is_recorded_without_asking() {
        use crate::companion::claude_quota::{on, SWITCH};
        let never = &mut |_: &str| -> bool { panic!("asked") };
        for (preset, want) in [(Preset::Yes, true), (Preset::No, false)] {
            let dir = tempfile::tempdir().unwrap();
            let keep = dir.path().join("csr-companion");
            assert_eq!(model_limits_step(&keep, preset, false, never), Some(want));
            assert_eq!(on(&keep), want);
            let file = crate::companion::paths::read_json(&keep.join(SWITCH));
            assert_eq!(file["from"], "installer");
        }
    }

    // ── what the step moved out of setup.rs ──

    /// Seed one candidate episode: a v2 reflection with a partial outcome and
    /// at least one touched file — exactly what a night pass would consider.
    fn seed_candidate(storage: &Storage, session: &str) {
        let content = serde_json::json!({
            "schema": "v2",
            "session_id": session,
            "project": "proj",
            "timestamp": "2026-08-11T10:00:00Z",
            "request": "do the thing",
            "outcome": "partial",
            "completed": "half of it",
            "files_modified": ["src/a.rs"],
        })
        .to_string();
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO reflections (id, content, tags, timestamp)
                     VALUES (?1, ?2, '[]', '2026-08-11T10:00:00Z')",
                    rusqlite::params![session, content],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn the_estimate_is_computed_from_the_real_corpus_and_labelled_an_estimate() {
        let storage = Storage::open_memory().unwrap();
        let empty = night_estimate(&storage, EffortTier::Balanced);
        assert_eq!(empty.candidates, 0, "an empty corpus estimates from zero");
        assert_eq!(empty.total_tokens(), 0);

        for index in 0..3 {
            seed_candidate(&storage, &format!("session-{index}"));
        }
        let seeded = night_estimate(&storage, EffortTier::Balanced);
        assert_eq!(
            seeded.candidates, 3,
            "the estimate must count the corpus, not a constant"
        );
        assert!(seeded.total_tokens() > 0);
        let label = seeded.label(EffortTier::Balanced);
        assert!(label.contains("estimate"), "not labelled: {label}");
        assert!(label.contains("3 candidate episodes"), "no basis: {label}");
    }

    #[test]
    fn auto_setup_makes_the_run_non_interactive() {
        let _guard = crate::daemon::dream_cadence::env_test_guard();
        std::env::set_var("CSR_AUTO_SETUP", "1");
        let auto = interactive();
        std::env::remove_var("CSR_AUTO_SETUP");
        assert!(!auto, "CSR_AUTO_SETUP=1 must never prompt");
    }

    #[test]
    fn a_declined_consent_stops_the_daemon_dreaming() {
        let storage = Storage::open_memory().unwrap();
        assert!(
            !dream_cadence::consent_declined(&storage),
            "never asked is not declined"
        );
        dream_cadence::record_consent(&storage, false).unwrap();
        assert!(dream_cadence::consent_declined(&storage));
        dream_cadence::record_consent(&storage, true).unwrap();
        assert!(!dream_cadence::consent_declined(&storage));
    }

    // ── the live bridge question ──

    #[test]
    fn interactive_handoff_setup_writes_yes_or_no() {
        for answer in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let keep = dir.path().join("csr-companion");
            auto_handoff_step(&keep, Preset::Unset, true, &mut |prompt, current| {
                assert!(prompt.contains("Move the lead to another agent automatically"));
                assert!(prompt.contains("weekly allowance runs low or the lead is unavailable"));
                assert!(prompt.contains("(on by default) Current setting: on. [Y/n]"));
                assert!(current);
                answer
            })
            .unwrap();
            let config = std::fs::read_to_string(keep.join("bridge.toml")).unwrap();
            let resolved = crate::bridge::config::load(&keep, dir.path()).unwrap();
            assert_eq!(resolved.config.defaults.auto_handoff, answer);
            assert!(resolved.config.lanes.is_empty());
            assert!(config.contains(&format!("auto_handoff = {answer}")));
        }
    }

    #[test]
    fn handoff_setup_rerun_shows_and_keeps_the_current_value_until_changed() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("csr-companion");
        let never = &mut |_: &str, _: bool| panic!("unexpected prompt");
        auto_handoff_step(&keep, Preset::Yes, false, never).unwrap();

        let path = keep.join("bridge.toml");
        let original = std::fs::read_to_string(&path)
            .unwrap()
            .replace("auto_handoff = true", "auto_handoff = true # owner comment");
        std::fs::write(&path, &original).unwrap();
        auto_handoff_step(&keep, Preset::Unset, true, &mut |prompt, current| {
            assert!(prompt.contains("Current setting: on. [Y/n]"));
            assert!(current);
            current
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        auto_handoff_step(&keep, Preset::Unset, true, &mut |_, _| false).unwrap();
        let declined = original.replace("auto_handoff = true", "auto_handoff = false");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), declined);
        auto_handoff_step(&keep, Preset::Unset, true, &mut |prompt, current| {
            assert!(prompt.contains("Current setting: off. [y/N]"));
            assert!(!current);
            current
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), declined);
        auto_handoff_step(&keep, Preset::Unset, true, &mut |_, _| true).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        auto_handoff_step(&keep, Preset::Yes, false, never).unwrap();
        auto_handoff_step(&keep, Preset::No, false, never).unwrap();
        assert!(
            !crate::bridge::handoff_config::defaults(&keep)
                .unwrap()
                .auto_handoff
        );
    }

    #[test]
    fn unattended_handoff_setup_writes_nothing_without_an_explicit_preset() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("csr-companion");
        let ask = &mut |_: &str, _: bool| panic!("unexpected prompt");
        let path = keep.join("bridge.toml");
        auto_handoff_step(&keep, Preset::Unset, false, ask).unwrap();
        assert!(!path.exists());

        let legacy = include_str!("../tests/fixtures/bridge/lead.toml");
        std::fs::create_dir_all(&keep).unwrap();
        for (original, expected) in [
            (legacy.to_owned(), true),
            (
                legacy.replace("[defaults]", "[defaults]\nauto_handoff = true # keep this"),
                true,
            ),
            (
                legacy.replace("[defaults]", "[defaults]\nauto_handoff = false # keep this"),
                false,
            ),
        ] {
            std::fs::write(&path, &original).unwrap();
            for input in [None, Some(""), Some("invalid")] {
                auto_handoff_step(&keep, parse_preset(input), false, ask).unwrap();
                assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
                assert_eq!(
                    handoff_config::defaults(&keep).unwrap().auto_handoff,
                    expected
                );
            }
        }
    }

    #[test]
    fn interactive_handoff_setup_on_legacy_config_defaults_to_yes() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path();
        let config = keep.join("bridge.toml");
        let legacy = include_str!("../tests/fixtures/bridge/lead.toml");
        std::fs::write(&config, legacy).unwrap();
        auto_handoff_step(keep, Preset::Unset, true, &mut |prompt, current| {
            assert!(prompt.contains("Current setting: on. [Y/n]"));
            assert!(current);
            current
        })
        .unwrap();
        assert!(handoff_config::defaults(keep).unwrap().auto_handoff);
        assert!(std::fs::read_to_string(config)
            .unwrap()
            .contains("auto_handoff = true"));
    }

    // ── the live bridge is on by default (10.1.3) ──

    const ALL: [Provider; 3] = [Provider::Claude, Provider::Codex, Provider::Agy];

    /// Instruction files under a temp home; never the real one.
    fn temp_targets(home: &Path) -> Targets {
        Targets {
            claude: vec![home.join(".claude/CLAUDE.md")],
            codex: instructions::codex_targets(&home.join(".codex")),
            agy: vec![
                home.join(".gemini/GEMINI.md"),
                home.join(".gemini/AGENTS.md"),
            ],
        }
    }

    /// Every location turning the bridge on writes, under a temp home.
    fn temp_place(home: &Path) -> BridgeFiles {
        BridgeFiles {
            home: home.to_path_buf(),
            codex_dir: home.join(".codex"),
            targets: temp_targets(home),
        }
    }

    fn finish(keep: &Path, place: &BridgeFiles, before: Option<bool>) -> Vec<String> {
        let mut lines = Vec::new();
        sync_and_notice(keep, Some(place), before, &mut |l| {
            lines.push(l.to_string())
        });
        lines
    }

    fn holds_block(path: &Path) -> bool {
        std::fs::read_to_string(path).is_ok_and(|t| t.contains(instructions::START))
    }

    /// No instruction, hook or MCP file exists under the temp home.
    fn nothing_written(place: &BridgeFiles) -> bool {
        files_under(&place.home).is_empty()
    }

    /// Every regular file under `dir`, recursively (none when `dir` is missing).
    fn files_under(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(at) = stack.pop() {
            for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn milestone_t1_1_default_on_new_install_writes_block_and_notice() {
        let _kill = scope::KillSwitchForTest::set(false);
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("csr-companion");
        let place = temp_place(&dir.path().join("home"));
        let never = &mut |_: &str| -> bool { panic!("asked") };

        // No tty, no installer answer: on, for every detected provider.
        let before = scope::consent_state(&keep);
        assert_eq!(before, None);
        assert_eq!(
            bridge_step_with_vendors(&keep, &ALL, Preset::Unset, None, false, never),
            Some(true)
        );
        assert!(scope::is_enabled(&keep));
        assert_eq!(scope::consented_vendors(&keep), ALL);
        let stored = crate::companion::paths::read_json(&keep.join(scope::SWITCH));
        assert_eq!(stored["from"], "default");
        assert!(keep.join("bridge.toml").is_file());

        // What setup does next for an on bridge: the vendor hooks and MCP entry, then the block.
        let fixture_exe = std::env::current_exe().unwrap();
        let fixture_binary = fixture_exe.as_path();
        setup_vendors::install_with_notice(
            &place.home,
            &place.codex_dir,
            fixture_binary,
            &scope::consented_vendors(&keep),
            |_| {},
        );
        let lines = finish(&keep, &place, before);
        let targets = &place.targets;
        for file in [&targets.claude[0], &targets.codex[0], &targets.agy[0]] {
            assert!(holds_block(file), "no block in {}", file.display());
        }
        let notice = default_on_notice(&place.written(&ALL));
        assert!(lines.ends_with(&notice), "notice missing: {lines:?}");
        assert!(notice[0].contains("Claude Code, Codex and agy sessions in one repo share notes"));
        assert!(notice[2].contains("`csr-engine companion bridge off`"));
        assert!(notice[2].contains("CSR_NO_BRIDGE=1"));

        // Every file turning the bridge on wrote under the home is named on line 2, and line 2
        // names nothing else.
        let written = files_under(&place.home);
        let expected: Vec<PathBuf> = vec![
            place.codex_dir.join("hooks.json"),
            place.home.join(".gemini/config/hooks.json"),
            place.home.join(".gemini/config/mcp_config.json"),
            place.home.join(".gemini/antigravity-cli/settings.json"),
            place
                .home
                .join(".claude-self-reflect/csr-companion/agy-allow-rules.json"),
            place.home.join(".claude-self-reflect/agy-allow-rules.lock"),
            targets.claude[0].clone(),
            targets.codex[0].clone(),
            targets.agy[0].clone(),
        ];
        let mut sorted = expected.clone();
        sorted.sort();
        assert_eq!(written, sorted, "files written under the home");
        let listed = format!(
            "{}.",
            expected
                .iter()
                .map(|f| f.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(
            notice[1].ends_with(&format!("into: {listed}")),
            "{}",
            notice[1]
        );
        for file in &written {
            assert!(
                notice[1].contains(&file.display().to_string()),
                "{} written but not named: {}",
                file.display(),
                notice[1]
            );
        }
        assert!(notice[1].starts_with(
            "It writes CSR hooks, an MCP server entry, agy permission settings, a receipt, a lock file and a marked csr:bridge block into: "
        ));
        // Claude Code gets no new hook entries from the bridge.
        assert!(!place.home.join(".claude/settings.json").exists());
        let home_text = place.home.display().to_string();

        // A person at a terminal gets a yes-default question; Enter (true) keeps it on.
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("csr-companion");
        let mut asked = Vec::new();
        let got = bridge_step_with_vendors(&keep, &ALL, Preset::Unset, None, true, &mut |p| {
            asked.push(p.to_string());
            true
        });
        assert_eq!(got, Some(true));
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("[Y/n]"), "{asked:?}");

        // The installer shows the same notice, with the same files, on its first screen.
        let dir = tempfile::tempdir().unwrap();
        let place = temp_place(&dir.path().join("home"));
        let prompt =
            installer_bridge_prompt_in(&dir.path().join("keep"), &ALL, Some(&place)).unwrap();
        let [what, written, off] = default_on_notice(&place.written(&ALL));
        assert_eq!(
            written,
            notice[1].replace(&home_text, &place.home.display().to_string())
        );
        assert_eq!(
            prompt,
            format!("initial|claude,codex,agy\n  {what}\n  {written}\n  {off}")
        );
    }

    #[test]
    fn milestone_t1_1_upgrade_never_answered_turns_on_with_notice_once() {
        let _kill = scope::KillSwitchForTest::set(false);
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("csr-companion");
        std::fs::create_dir_all(&keep).unwrap();
        let place = temp_place(&dir.path().join("home"));
        let targets = &place.targets;
        // An older agy rule file that already exists receives the block, text kept.
        std::fs::create_dir_all(dir.path().join("home/.gemini")).unwrap();
        std::fs::write(&targets.agy[1], "my rules\n").unwrap();
        let never = &mut |_: &str| -> bool { panic!("asked") };

        // Upgrade through the installer: Enter at the bridge question forwards yes.
        let before = scope::consent_state(&keep);
        assert_eq!(
            bridge_step_with_vendors(
                &keep,
                &ALL,
                Preset::Yes,
                Some("claude,codex,agy"),
                false,
                never
            ),
            Some(true)
        );
        let lines = finish(&keep, &place, before);
        let notices = |lines: &[String]| {
            lines
                .iter()
                .filter(|l| l.starts_with("Live bridge: on by default"))
                .count()
        };
        assert_eq!(notices(&lines), 1);
        assert!(lines
            .iter()
            .any(|l| l.contains(&targets.agy[1].display().to_string())));
        assert!(std::fs::read_to_string(&targets.agy[1])
            .unwrap()
            .starts_with("my rules\n"));
        assert!(!targets.agy[0].exists(), "one agy file only");

        // The next setup sees an answer on file: no notice again.
        let before = scope::consent_state(&keep);
        assert_eq!(
            bridge_step_with_vendors(&keep, &ALL, Preset::Unset, None, false, never),
            Some(true)
        );
        assert_eq!(notices(&finish(&keep, &place, before)), 0);
    }

    #[test]
    fn milestone_t1_1_upgrade_chose_off_stays_off_and_writes_nothing() {
        let _kill = scope::KillSwitchForTest::set(false);
        let never = &mut |_: &str| -> bool { panic!("asked") };
        for (preset, interactive) in [
            (Preset::Unset, false),
            (Preset::Unset, true),
            (Preset::Yes, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let keep = dir.path().join("csr-companion");
            let place = temp_place(&dir.path().join("home"));
            scope::set_enabled(&keep, false, "setup", &[]).unwrap();
            let before = scope::consent_state(&keep);
            assert_eq!(
                bridge_step_with_vendors(&keep, &ALL, preset, None, interactive, never),
                Some(false)
            );
            assert_eq!(scope::consent_state(&keep), Some(false));
            assert!(finish(&keep, &place, before).is_empty());
            assert!(nothing_written(&place));
            assert!(!keep.join("bridge.toml").exists());
            assert!(installer_bridge_prompt_in(&keep, &ALL, Some(&place)).is_none());
        }
    }

    #[test]
    fn milestone_t1_1_explicit_no_records_chose_off() {
        let _kill = scope::KillSwitchForTest::set(false);
        let never = &mut |_: &str| -> bool { panic!("asked") };
        for (preset, interactive, from) in [
            (Preset::No, false, "installer"),
            (Preset::Unset, true, "setup"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let keep = dir.path().join("csr-companion");
            let place = temp_place(&dir.path().join("home"));
            let got = if interactive {
                bridge_step_with_vendors(&keep, &ALL, preset, None, true, &mut |_| false)
            } else {
                bridge_step_with_vendors(&keep, &ALL, preset, None, false, never)
            };
            assert_eq!(got, Some(false));
            assert_eq!(scope::consent_state(&keep), Some(false));
            let stored = crate::companion::paths::read_json(&keep.join(scope::SWITCH));
            assert_eq!(stored["from"], from);
            assert!(finish(&keep, &place, None).is_empty());
            assert!(nothing_written(&place));
            assert!(!keep.join("bridge.toml").exists());
        }
    }

    #[test]
    fn milestone_t1_1_kill_switch_at_install_is_off_and_writes_no_files() {
        let _kill = scope::KillSwitchForTest::set(true);
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("csr-companion");
        let place = temp_place(&dir.path().join("home"));
        let never = &mut |_: &str| -> bool { panic!("asked") };

        assert!(installer_bridge_prompt_in(&keep, &ALL, Some(&place)).is_none());
        for (preset, interactive) in [
            (Preset::Unset, false),
            (Preset::Unset, true),
            (Preset::Yes, false),
        ] {
            let before = scope::consent_state(&keep);
            assert_eq!(
                bridge_step_with_vendors(&keep, &ALL, preset, None, interactive, never),
                Some(false)
            );
            assert!(finish(&keep, &place, before).is_empty());
        }
        let stored = crate::companion::paths::read_json(&keep.join(scope::SWITCH));
        assert_eq!(stored["on"], false);
        assert_eq!(stored["from"], "kill_switch");
        assert!(nothing_written(&place));
        assert!(!keep.join("bridge.toml").exists());
    }

    #[test]
    fn bridge_installer_answer_is_recorded_without_asking() {
        use crate::bridge::item::Provider;
        use crate::bridge::scope::{is_enabled, SWITCH};
        let _kill = scope::KillSwitchForTest::set(false);
        let never = &mut |_: &str| -> bool { panic!("asked") };
        let vendors = [Provider::Claude, Provider::Codex];
        for (preset, want) in [(Preset::Yes, true), (Preset::No, false)] {
            let dir = tempfile::tempdir().unwrap();
            let keep = dir.path().join("csr-companion");
            assert_eq!(
                bridge_step_with_vendors(&keep, &vendors, preset, None, false, never),
                Some(want)
            );
            assert_eq!(is_enabled(&keep), want);
            assert_eq!(keep.join("bridge.toml").is_file(), want);
            let stored = crate::companion::paths::read_json(&keep.join(SWITCH));
            assert_eq!(stored["from"], "installer");
            assert_eq!(stored["vendors"], json!(["claude", "codex"]));
        }
    }

    #[test]
    fn bridge_upgrade_requires_a_named_answer_and_notifies_the_pane_once() {
        let _kill = scope::KillSwitchForTest::set(false);
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path();
        let original = [Provider::Claude];
        let current = [Provider::Claude, Provider::Codex, Provider::Agy];
        let never = &mut |_: &str| -> bool { panic!("unexpected prompt") };
        scope::set_enabled(keep, true, "setup", &original).unwrap();

        let prompt = installer_bridge_prompt(keep, &current).unwrap();
        assert!(prompt.starts_with("add|codex,agy\n"));
        assert!(prompt.contains("OpenAI (Codex), Google (agy / Neon)"));
        assert!(!prompt.contains("Anthropic"));
        assert_eq!(
            bridge_step_with_vendors(keep, &current, Preset::Yes, None, false, never),
            Some(true)
        );
        assert_eq!(scope::consented_vendors(keep), original);
        let mut pane_notice = None;
        crate::companion::bridge_view::refresh_setup_notice(keep, &mut pane_notice, 1.0);
        let (notice, _) = pane_notice.as_ref().unwrap();
        assert!(notice.contains("OpenAI (Codex), Google (agy / Neon)"));
        assert!(notice.contains("csr-engine companion bridge on"));
        crate::companion::bridge_view::refresh_setup_notice(keep, &mut pane_notice, 14.0);
        assert!(pane_notice.is_none());

        let mut asked = 0;
        bridge_step_with_vendors(keep, &current, Preset::Unset, None, true, &mut |prompt| {
            asked += 1;
            assert!(prompt.contains("Add these vendors"));
            false
        });
        assert_eq!(asked, 1);
        assert_eq!(scope::consented_vendors(keep), original);
        assert!(setup_vendors::take_notice(keep).is_none());

        bridge_step_with_vendors(keep, &current, Preset::Yes, Some("agy"), false, never);
        assert_eq!(
            scope::consented_vendors(keep),
            [Provider::Claude, Provider::Agy]
        );
        bridge_step_with_vendors(keep, &current, Preset::Unset, None, true, &mut |_| true);
        assert!(installer_bridge_prompt(keep, &current).is_none());
        assert_eq!(scope::consented_vendors(keep).len(), current.len());
        assert!(setup_vendors::take_notice(keep).is_none());
    }

    #[test]
    fn bridge_pending_vendor_hook_blocks_automatic_enrollment_and_delivery() {
        use crate::bridge::{
            agy,
            item::{ItemKind, Origin, Trust},
            store,
        };
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let mut git = std::process::Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                git.env_remove(key);
            }
        }
        assert!(git
            .args(["init", "-q"])
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        scope::set_enabled(&keep, true, "setup", &[Provider::Claude]).unwrap();
        let book = store::BridgeStore::open(&store::default_path(&keep)).unwrap();
        let auto_session = "synthetic-agy-auto-session";
        let now = store::now_secs();
        let input = agy::AgyHookInput {
            conversation_id: Some(auto_session.into()),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            ..Default::default()
        };
        let start = || agy::handle_hook_at(&keep, "session-start", &input, &mut Vec::new(), now);
        start().unwrap();
        assert!(book.session_by_id(auto_session).unwrap().is_none());

        // An explicit join still binds the session. Its automatic hook waits for
        // named approval even when a peer has already addressed an item to it.
        let manual_session = "synthetic-agy-manual-session";
        let manual_input = agy::AgyHookInput {
            conversation_id: Some(manual_session.into()),
            invocation_num: Some(1),
            ..input.clone()
        };
        let (room, worktree) =
            scope::resolve_room(dir.path(), Instant::now() + Duration::from_secs(5)).unwrap();
        let agy_origin = Origin {
            provider: Provider::Agy,
            session: manual_session.into(),
            worktree: worktree.clone(),
        };
        store::explicit_join(&book, &room, &agy_origin, None, now).unwrap();
        let peer = Origin {
            provider: Provider::Claude,
            session: "synthetic-claude-session".into(),
            worktree,
        };
        store::explicit_join(&book, &room, &peer, None, now).unwrap();
        let summary = "Synthetic note awaiting approval";
        book.publish(
            store::PublishRequest {
                room,
                origin: peer,
                kind: ItemKind::Ask,
                summary: summary.into(),
                data: json!({}),
                to: Some(manual_session.into()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "pending-vendor-approval".into(),
                caused_by: None,
                observed_at: now,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();
        let invoke = |at| {
            let mut out = Vec::new();
            let delivered =
                agy::handle_hook_at(&keep, "pre-invocation", &manual_input, &mut out, at).unwrap();
            (delivered, String::from_utf8(out).unwrap())
        };
        let (delivered, output) = invoke(now + 1.);
        assert!(!delivered);
        assert_eq!(output.trim(), "{}");
        assert!(book
            .has_pending_addressed(manual_session, now + 1.)
            .unwrap());

        scope::set_enabled(&keep, true, "setup", &[Provider::Claude, Provider::Agy]).unwrap();
        start().unwrap();
        assert!(book.session_by_id(auto_session).unwrap().is_some());
        let (delivered, output) = invoke(now + 2.);
        assert!(delivered && output.contains(summary));
    }

    #[test]
    fn bridge_installer_disclosure_covers_every_body_kind() {
        use crate::bridge::item::BodyKind;
        let _kill = scope::KillSwitchForTest::set(false);
        let dir = tempfile::tempdir().unwrap();
        let place = temp_place(&dir.path().join("home"));
        let prompt =
            installer_bridge_prompt_in(&dir.path().join("keep"), &[Provider::Claude], Some(&place))
                .unwrap();
        assert!(prompt.starts_with("initial|claude\n"));
        assert_eq!(
            prompt.lines().count(),
            4,
            "header plus a 3-line notice: {prompt}"
        );
        assert!(prompt.contains("summaries"));
        for kind in [
            BodyKind::Diff,
            BodyKind::File,
            BodyKind::Transcript,
            BodyKind::ToolOutput,
        ] {
            assert!(prompt.contains(&kind.as_str().replace('_', " ")));
        }
    }
}
