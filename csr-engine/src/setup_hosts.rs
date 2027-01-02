//! Host selection and read-back outcomes for plain setup.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::bridge::{item::Provider, scope, setup_agy};
use crate::companion::{neon::native, paths::Paths};
use crate::hooks::{self, install_codex};

use super::{
    codex_config_path, codex_mcp_disabled, codex_step_text, companion_step, find_on_path, install,
    next_steps, register_mcp_server, stable_engine_path, CodexMcpOutcome, CompanionOutcome,
    McpFailure, RelayReport, CODEX_TIMEOUT, COMPANION_TIMEOUT,
};

/// One line in the setup output: what calls `claude -p`, under whose account,
/// and the switch that stops it. The README and the docs-site installation page
/// carry the full text; keep the three in step.
pub(super) const CLAUDE_P_NOTICE: &str = "  Note: session briefings, narratives, ratification and dreams run `claude -p` on your own Claude account (your plan's usage). CSR_NO_AI_NARRATIVES=1 turns them all off; CSR_NO_DREAMING=1 stops dreams only.";

#[derive(clap::Args, Debug)]
pub struct SetupArgs {
    /// Set what-if questions for a vendor session, on or off.
    #[arg(long, num_args = 2, value_names = ["AGENT", "ON|OFF"], conflicts_with_all = ["anthropic_key", "no_companion", "codex_only", "host_memory", "dreams_to_agent"])]
    what_if: Vec<String>,
    /// Anthropic API key for AI narrative enrichment
    #[arg(long)]
    anthropic_key: Option<String>,
    /// Skip installing the csr-companion plugin
    #[arg(long)]
    no_companion: bool,
    /// Only register the Codex MCP server
    #[arg(long)]
    codex_only: bool,
    /// Only configure local recall, recap and confirmed edits for the selected hosts
    #[arg(
        long,
        value_enum,
        num_args = 1..,
        conflicts_with_all = ["anthropic_key", "no_companion", "codex_only"]
    )]
    host_memory: Vec<HostMemoryTarget>,
    /// Only say whether new dreams go to your agent by themselves (on by default). In herdr they
    /// can reach an idle agent; elsewhere they go with your next message
    #[arg(
        long,
        value_enum,
        value_name = "on|off",
        conflicts_with_all = ["anthropic_key", "no_companion", "codex_only", "host_memory"]
    )]
    dreams_to_agent: Option<Switch>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
enum Switch {
    On,
    Off,
}

impl SetupArgs {
    pub async fn run(self, db_path: &Path, projects_dir: &Path) -> Result<()> {
        if let [agent, setting] = self.what_if.as_slice() {
            let target = match agent.as_str() {
                "codex" => HostMemoryTarget::Codex,
                "agy" => HostMemoryTarget::Agy,
                "claude" => bail!("Change Dreams in Claude Code's /config."),
                _ => bail!("Use codex or agy as the agent."),
            };
            let on = match setting.as_str() {
                "on" => true,
                "off" => false,
                _ => bail!("Use on or off."),
            };
            crate::companion::neon::native::set(
                &crate::companion::paths::Paths::from_env(),
                target.provider(),
                on,
            )?;
            let home = dirs::home_dir().context("cannot determine the home directory")?;
            target.set_reader(&home, &engine_for_hooks()?, on)?;
            println!("What-if questions for {agent}: {setting}.");
            return Ok(());
        }
        if let Some(switch) = self.dreams_to_agent {
            let keep = crate::companion::private::default_root();
            let on = switch == Switch::On;
            let mut say = |line: &str| eprintln!("  {line}");
            crate::bridge::duck_setting::setup_step(&keep, Some(on), None, &mut say)?;
            return Ok(());
        }
        if !self.host_memory.is_empty() {
            return install_selected_memory_hooks(&self.host_memory);
        }
        if self.codex_only {
            return codex_only();
        }
        super::handle(
            db_path,
            projects_dir,
            self.anthropic_key,
            !self.no_companion,
        )
        .await
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
enum HostMemoryTarget {
    Codex,
    Agy,
    Off,
}

impl HostMemoryTarget {
    fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Agy => "agy",
            Self::Off => unreachable!(),
        }
    }

    fn provider(self) -> Provider {
        match self {
            Self::Codex => Provider::Codex,
            Self::Agy => Provider::Agy,
            Self::Off => unreachable!("off is a switch for both hosts"),
        }
    }

    fn install(self, home: &Path, binary: &Path) -> Result<bool> {
        match self {
            Self::Codex if codex_mcp_disabled() => bail!("disabled by CSR_NO_CODEX_MCP"),
            Self::Agy if !crate::companion::agy::enabled() => bail!("disabled by CSR_NO_AGY"),
            Self::Codex => install_codex::install_memory_for_setup(
                &install_codex::codex_home(home),
                binary,
                scope::is_provider_enabled(
                    &crate::companion::private::default_root(),
                    Provider::Codex,
                ),
                self.reader_on(home),
            ),
            Self::Agy => setup_agy::install_memory_into(home, binary),
            Self::Off => unreachable!("off is a switch for both hosts"),
        }
    }

    fn file(self, home: &Path) -> std::path::PathBuf {
        match self {
            Self::Codex => install_codex::hooks_file(&install_codex::codex_home(home)),
            Self::Agy => setup_agy::hooks_file(home),
            Self::Off => unreachable!(),
        }
    }

    fn disabled(self) -> Option<&'static str> {
        match self {
            Self::Codex if codex_mcp_disabled() => Some("CSR_NO_CODEX_MCP"),
            Self::Agy if !crate::companion::agy::enabled() => Some("CSR_NO_AGY"),
            _ if hooks::host_memory_disabled() => Some("CSR_NO_HOST_MEMORY"),
            _ => None,
        }
    }

    fn remove(self, home: &Path) -> Result<bool> {
        match self {
            Self::Codex => install_codex::remove_memory_from(&install_codex::codex_home(home)),
            Self::Agy => setup_agy::remove_memory_from(home),
            Self::Off => unreachable!(),
        }
    }

    fn reader_on(self, home: &Path) -> bool {
        crate::companion::neon::native::enabled(
            &crate::companion::paths::Paths::new(home.to_path_buf()),
            self.provider(),
        )
    }

    fn set_reader(self, home: &Path, binary: &Path, on: bool) -> Result<bool> {
        if on && !scope::host_setup_enabled(self.provider()) {
            return Ok(false);
        }
        if on
            && !self.file(home).try_exists()?
            && !scope::installed_vendors(home).contains(&self.provider())
        {
            return Ok(false);
        }
        match self {
            Self::Codex => {
                install_codex::set_reader_hook(&install_codex::codex_home(home), binary, on)
            }
            Self::Agy => setup_agy::set_reader_hook(home, binary, on),
            Self::Off => unreachable!(),
        }
    }
}

fn engine_for_hooks() -> Result<std::path::PathBuf> {
    let executable = std::env::current_exe().context("cannot determine the CSR executable path")?;
    Ok(stable_engine_path(
        std::env::args_os().next().as_deref(),
        &std::env::current_dir().unwrap_or_default(),
        std::env::var_os("PATH").as_deref(),
        &executable,
    ))
}

pub(super) fn set_dreams_reader_hook(paths: &Paths, provider: Provider, on: bool) -> Result<()> {
    let target = match provider {
        Provider::Codex => HostMemoryTarget::Codex,
        Provider::Pi => anyhow::bail!("Pi uses its own interactive extension"),
        Provider::Agy => HostMemoryTarget::Agy,
        Provider::Claude => unreachable!("Claude Code has its own Dreams option"),
    };
    target.set_reader(&paths.home, &engine_for_hooks()?, on)?;
    Ok(())
}

/// `carried`: the answer is an old one that an upgrade carries over. It does not turn off an
/// agent that the person has turned on by name.
pub(super) fn apply_dreams_consent(
    paths: &Paths,
    granted: bool,
    carried: bool,
    update_reader: &mut dyn FnMut(Provider, bool) -> Result<()>,
) -> Result<()> {
    let mut failures = Vec::new();
    for target in [HostMemoryTarget::Codex, HostMemoryTarget::Agy] {
        let provider = target.provider();
        if carried && !granted && native::turned_on(paths, provider) {
            continue;
        }
        let retry = |on| {
            format!(
                "Run `csr-engine setup --what-if {} {}`",
                provider.as_str(),
                if on { "on" } else { "off" }
            )
        };
        let setting = native::setup_consent(paths, provider, granted);
        if let Err(error) = &setting {
            failures.push(format!(
                "{} setting: {error:#}. {}",
                target.label(),
                retry(granted)
            ));
        }
        if !granted || setting.is_ok() {
            let on = granted && native::enabled(paths, provider);
            if let Err(error) = update_reader(provider, on) {
                failures.push(format!(
                    "{} reader hook: {error:#}. {}",
                    target.label(),
                    retry(on)
                ));
            }
        }
    }
    anyhow::ensure!(
        failures.is_empty(),
        "could not set what-if questions: {}",
        failures.join("; ")
    );
    Ok(())
}

fn install_selected_memory_hooks(targets: &[HostMemoryTarget]) -> Result<()> {
    let home = dirs::home_dir().context("cannot determine the home directory")?;
    let keep = crate::companion::private::default_root();
    let binary = engine_for_hooks()?;
    if targets.contains(&HostMemoryTarget::Off) {
        anyhow::ensure!(targets.len() == 1, "use off by itself");
        let mut failures = Vec::new();
        for target in [HostMemoryTarget::Codex, HostMemoryTarget::Agy] {
            let provider = target.provider();
            let result = hooks::host_memory_settings::set_off(&keep, provider, true)
                .map_err(anyhow::Error::from)
                .and_then(|()| {
                    if target.disabled().is_some() {
                        Ok(false)
                    } else {
                        let removed = target.remove(&home)?;
                        let reader_changed =
                            target.set_reader(&home, &binary, target.reader_on(&home))?;
                        Ok(removed || reader_changed)
                    }
                });
            match result {
                Ok(_) => eprintln!("  {} local memory off: {}. Run csr-engine setup --host-memory {} to turn it on.", target.label(), target.file(&home).display(), provider.as_str()),
                Err(error) => { eprintln!("  {} local memory: {error:#}", target.label()); failures.push(provider.as_str()); }
            }
        }
        anyhow::ensure!(
            failures.is_empty(),
            "local memory could not be turned off for {}",
            failures.join(", ")
        );
        return Ok(());
    }
    if hooks::host_memory_disabled() {
        bail!("local host hooks are disabled by CSR_NO_HOST_MEMORY");
    }
    let installed = scope::installed_vendors(&home);
    let mut failed = Vec::new();
    for target in [HostMemoryTarget::Codex, HostMemoryTarget::Agy] {
        if !targets.contains(&target) {
            continue;
        }
        let provider = target.provider();
        let report = if installed.contains(&provider) {
            target.install(&home, &binary).and_then(|changed| {
                hooks::host_memory_settings::set_off(&keep, provider, false)?;
                Ok(changed)
            })
        } else {
            Err(anyhow::anyhow!("host is not installed"))
        };
        match report {
            Ok(changed) => {
                let status = if changed {
                    "installed"
                } else {
                    "already current"
                };
                eprintln!("  {} local hooks {status} in {}. Recall, opening recap and confirmed edits. Turn off with csr-engine setup --host-memory off.", target.label(), target.file(&home).display());
                match target {
                    HostMemoryTarget::Codex => {
                        eprintln!(
                            "  {}",
                            install_codex::memory_trust_status(&install_codex::codex_home(&home))
                        )
                    }
                    HostMemoryTarget::Agy if changed => {
                        eprintln!("  Start a new agy session to load the updated hooks.");
                    }
                    HostMemoryTarget::Agy => {}
                    HostMemoryTarget::Off => unreachable!(),
                }
            }
            Err(error) => {
                eprintln!("  {} local hook setup failed. {error:#}", target.label());
                failed.push(provider.as_str());
            }
        }
    }
    if !failed.is_empty() {
        bail!(
            "local hooks could not be configured for {}",
            failed.join(", ")
        );
    }
    Ok(())
}

fn install_default_memory_hooks() -> Vec<String> {
    let Some(home) = dirs::home_dir() else {
        return vec!["Local memory setup failed: home directory unavailable.".into()];
    };
    let Ok(exe) = std::env::current_exe() else {
        return vec!["Local memory setup failed: executable unavailable.".into()];
    };
    let binary = stable_engine_path(
        std::env::args_os().next().as_deref(),
        &std::env::current_dir().unwrap_or_default(),
        std::env::var_os("PATH").as_deref(),
        &exe,
    );
    let keep = crate::companion::private::default_root();
    let mut failures = Vec::new();
    for target in [HostMemoryTarget::Codex, HostMemoryTarget::Agy] {
        let provider = target.provider();
        let name = target.label();
        let installed = match target {
            HostMemoryTarget::Codex => find_on_path("codex").is_some(),
            HostMemoryTarget::Agy => scope::installed_vendors(&home).contains(&provider),
            HostMemoryTarget::Off => unreachable!(),
        };
        let file = target.file(&home);
        if let Some(reason) = target.disabled() {
            eprintln!("  {name}: local hooks skipped ({reason} is set).");
        } else if hooks::host_memory_settings::is_off(&keep, provider) {
            eprintln!(
                "  {name}: local memory off. Run csr-engine setup --host-memory {} to turn it on.",
                provider.as_str()
            );
            if installed {
                if let Err(error) = target.set_reader(&home, &binary, target.reader_on(&home)) {
                    failures.push(format!(
                        "{name}: what-if hook failed in {}: {error:#}",
                        file.display()
                    ));
                }
            }
        } else if !installed {
            eprintln!("  {name}: local hooks skipped (not installed).");
        } else {
            match target.install(&home, &binary) {
                Ok(changed) => {
                    let action = if changed {
                        "installed"
                    } else {
                        "already current"
                    };
                    let notice = if target == HostMemoryTarget::Codex {
                        install_codex::memory_trust_status(&install_codex::codex_home(&home))
                    } else {
                        "start a new agy session to load the hooks"
                    };
                    eprintln!("  {name}: local hooks {action} in {} for recall, opening recap and confirmed edits; {notice}. Turn off with csr-engine setup --host-memory off.", file.display());
                }
                Err(error) => {
                    let failure = format!(
                        "{name}: local hooks failed in {}: {error:#}",
                        file.display()
                    );
                    eprintln!("  {failure}");
                    failures.push(failure);
                }
            }
        }
    }
    failures
}

pub(super) struct SetupHosts {
    claude: Option<Result<ClaudeRegistration, McpFailure>>,
    codex: CodexStep,
    agy: Option<Result<bool>>,
    hook_error: Option<String>,
    memory_failures: Vec<String>,
}

pub(super) enum ClaudeRegistration {
    Verified,
    Disabled,
}

impl SetupHosts {
    pub(super) fn register() -> Self {
        let claude = if find_on_path("claude").is_some() {
            let result = register_mcp_server();
            if result.is_err() {
                eprintln!("  Claude Code: MCP registration failed. See the setup summary.");
            }
            Some(result)
        } else {
            eprintln!("  Claude Code: not installed, skipped");
            None
        };
        let codex = CodexStep::run();
        codex.print();
        let agy = register_agy_search();
        Self {
            claude,
            codex,
            agy,
            hook_error: None,
            memory_failures: Vec::new(),
        }
    }

    pub(super) fn has_claude(&self) -> bool {
        self.claude.is_some()
    }

    pub(super) fn install_hooks(&mut self) {
        if self.has_claude() {
            self.hook_error = hook_install_step(|| crate::hooks::install::handle(true));
        } else {
            eprintln!("  Claude Code hooks skipped because Claude Code is absent.");
        }
        self.memory_failures = install_default_memory_hooks();
    }

    pub(super) fn complete(&self) -> Result<()> {
        let mcp_failed = self.claude.as_ref().is_some_and(Result::is_err)
            || self.codex.failed()
            || self.agy.as_ref().is_some_and(Result::is_err);
        if (mcp_failed && !matches!(self.claude, Some(Ok(ClaudeRegistration::Verified))))
            || self.hook_error.is_some()
        {
            bail!(incomplete_error(mcp_failed, self.hook_error.is_some()));
        }
        if self.verified_count() == 0 {
            bail!("no MCP host verified. Install Claude Code, Codex or agy and run setup again");
        }
        Ok(())
    }

    pub(super) fn verified_count(&self) -> usize {
        usize::from(matches!(
            self.claude.as_ref(),
            Some(Ok(ClaudeRegistration::Verified))
        )) + usize::from(self.codex.verified())
            + usize::from(matches!(self.agy, Some(Ok(_))))
    }

    pub(super) fn completion_headline(&self, daemon_failed: bool) -> String {
        let mut failed = Vec::new();
        if self.codex.failed() {
            failed.push("Codex (see step 2)");
        }
        if self.agy.as_ref().is_some_and(Result::is_err) {
            failed.push("agy (see step 2)");
        }
        if daemon_failed {
            failed.push("the daemon (see step 8)");
        }
        if failed.is_empty() {
            "Setup Complete".into()
        } else {
            format!("Setup Complete, except {}", failed.join(", "))
        }
    }

    pub(super) fn incomplete_details(&self) -> String {
        let mut details =
            "  The import is done. See the host registration results in step 2.\n".to_string();
        if let Some(claude) = &self.claude {
            let mcp = claude.as_ref().err();
            if mcp.is_some() || self.hook_error.is_some() {
                details = incomplete_report(mcp, self.hook_error.as_deref());
            }
        }
        for failure in &self.memory_failures {
            details.push_str(&format!("  {failure}\n"));
        }
        details
    }

    pub(super) async fn install_companion(&self, companion: bool) -> Option<RelayReport> {
        if !self.has_claude() || !companion {
            return None;
        }
        tokio::task::spawn_blocking(move || {
            let home = dirs::home_dir().unwrap_or_default();
            let engine = std::env::current_exe().unwrap_or_default();
            companion_step(true, Path::new("claude"), &home, &engine, COMPANION_TIMEOUT)
        })
        .await
        .unwrap_or_else(|e| {
            Some(RelayReport {
                outcome: CompanionOutcome::Failed {
                    reason: format!("the install task did not finish: {e}"),
                },
                changed: false,
                steps: Vec::new(),
            })
        })
    }

    pub(super) fn print_next_steps(&self, report: Option<&RelayReport>) {
        for failure in &self.memory_failures {
            eprintln!("  {failure}");
        }
        if self.codex.failed() {
            eprintln!("  Codex MCP registration failed. See step 2.");
        }
        if self.agy.as_ref().is_some_and(Result::is_err) {
            eprintln!("  agy MCP registration failed. See step 2.");
        } else if matches!(self.agy, Some(Ok(_))) {
            eprintln!("Open a new agy session to load the MCP tools.");
        }
        if self.has_claude() {
            eprint!("{}", next_steps(report));
        }
        if self.codex.verified() {
            eprintln!("Open a new Codex session to load the MCP tools. If Codex flags new or changed hooks, review them in Codex using /hooks.");
        }
    }
}

fn register_agy_search() -> Option<Result<bool>> {
    if !crate::companion::agy::enabled() {
        eprintln!("  agy: skipped (CSR_NO_AGY is set)");
        return None;
    }
    let home = dirs::home_dir()?;
    if !setup_agy::is_agy_installed(&home) {
        eprintln!("  agy: not installed, skipped");
        return None;
    }
    let result = (|| {
        let exe = std::env::current_exe()?;
        let binary = stable_engine_path(
            std::env::args_os().next().as_deref(),
            &std::env::current_dir().unwrap_or_default(),
            std::env::var_os("PATH").as_deref(),
            &exe,
        );
        setup_agy::install_search_into(&home, &binary)
    })();
    match &result {
        Ok(true) => eprintln!(
            "  agy: MCP search registered and confirmed in {}.",
            setup_agy::mcp_file(&home).display()
        ),
        Ok(false) => eprintln!(
            "  agy: existing MCP search registration confirmed in {}.",
            setup_agy::mcp_file(&home).display()
        ),
        Err(error) => eprintln!("  agy: MCP registration failed. {error:#}"),
    }
    Some(result)
}

/// Check the registered invocation without running it. Accept the top-level
/// options that reach MCP in main, including an explicit serve with import,
/// watch, enrichment or backfill. Subcommands and benchmark mode exit first.
pub(super) fn mcp_launch_args(args: &serde_json::Value) -> bool {
    if args.is_null() {
        return true;
    }
    let Some(args) = args.as_array() else {
        return false;
    };
    let mut args = args.iter();
    let mut seen = std::collections::BTreeSet::new();
    let mut batch = false;
    while let Some(arg) = args.next() {
        let Some(arg) = arg.as_str() else {
            return false;
        };
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(flag, value)| (flag, Some(value)));
        if !seen.insert(flag) {
            return false;
        }
        match flag {
            "--" if inline.is_none() && args.len() == 0 => break,
            "--serve" if inline.is_none() => {}
            "--import" | "--watch" | "--enrich" | "--backfill-saga" if inline.is_none() => {
                batch = true;
            }
            "--db-path" | "--projects-dir" | "--limit" => {
                let value = inline.or_else(|| {
                    args.next()
                        .and_then(serde_json::Value::as_str)
                        .filter(|value| !value.starts_with('-'))
                });
                if !value.is_some_and(|value| {
                    !value.is_empty() && (flag != "--limit" || value.parse::<usize>().is_ok())
                }) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    !batch || seen.contains("--serve")
}

enum CodexStep {
    Absent,
    OptedOut,
    PathError(std::io::Error),
    Registration(CodexMcpOutcome),
}

impl CodexStep {
    fn run() -> Self {
        if codex_mcp_disabled() {
            return Self::OptedOut;
        }
        let Some(codex) = find_on_path("codex") else {
            return Self::Absent;
        };
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => return Self::PathError(error),
        };
        // Keep the stable name when an upgrade can repoint it.
        let binary = stable_engine_path(
            std::env::args_os().next().as_deref(),
            &std::env::current_dir().unwrap_or_default(),
            std::env::var_os("PATH").as_deref(),
            &exe,
        );
        let outcome = crate::bridge::setup_codex_approvals::register_for_setup(
            &codex,
            codex_config_path().as_deref(),
            &binary.to_string_lossy(),
            CODEX_TIMEOUT,
            &crate::companion::private::default_root(),
        );
        if matches!(
            &outcome,
            CodexMcpOutcome::Registered { .. } | CodexMcpOutcome::AlreadyCurrent
        ) {
            if let Err(error) = crate::companion::codex_compact::setup_native(&codex) {
                eprintln!("  Codex native auto-compact: {error}");
            }
        }
        Self::Registration(outcome)
    }

    fn print(&self) {
        match self {
            Self::Absent => eprintln!("  Codex: not installed, skipped"),
            Self::OptedOut => eprintln!("  Codex: skipped (CSR_NO_CODEX_MCP is set)"),
            Self::PathError(error) => {
                eprintln!("  Codex: not registered (cannot determine our own path: {error})")
            }
            Self::Registration(outcome) => eprint!("{}", codex_step_text(outcome)),
        }
    }

    fn verified(&self) -> bool {
        matches!(
            self,
            Self::Registration(
                CodexMcpOutcome::Registered { .. } | CodexMcpOutcome::AlreadyCurrent
            )
        )
    }

    fn failed(&self) -> bool {
        matches!(
            self,
            Self::PathError(_)
                | Self::Registration(
                    CodexMcpOutcome::Failed { .. }
                        | CodexMcpOutcome::Unverified { .. }
                        | CodexMcpOutcome::LeftAlone { .. }
                )
        )
    }
}

/// Run only the Codex registration for an existing installation.
pub fn codex_only() -> Result<()> {
    install::backup(&crate::companion::private::default_root())?;
    let step = CodexStep::run();
    step.print();
    if step.verified() || matches!(step, CodexStep::Absent | CodexStep::OptedOut) {
        Ok(())
    } else {
        bail!("Codex MCP server not registered");
    }
}

pub(super) fn hook_install_step(install: impl FnOnce() -> Result<()>) -> Option<String> {
    match install() {
        Ok(()) => None,
        Err(e) => {
            eprintln!("  Warning: hook installation failed: {e}");
            Some(e.to_string())
        }
    }
}

pub(super) fn incomplete_report(mcp: Option<&McpFailure>, hook_error: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(error) = hook_error {
        out.push_str(&format!(
            "  Hook install failed: {error}\n  Hooks from an earlier install, if any, are unchanged. Run: csr-engine hook install --apply\n"
        ));
    }
    if let Some(failure) = mcp {
        let done = if hook_error.is_some() {
            "The import is done."
        } else {
            "Hooks and import are done."
        };
        out.push_str(&format!(
            "  {done} {}\n  {}\n",
            failure.summary, failure.detail
        ));
    } else {
        out.push_str("  The import and the MCP registration are done.\n");
    }
    out
}

pub(super) fn incomplete_error(mcp_failed: bool, hooks_failed: bool) -> &'static str {
    match (mcp_failed, hooks_failed) {
        (true, true) => "MCP server not registered and hook install failed",
        (true, false) => "MCP server not registered",
        _ => "hook install failed",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::mcp_launch_args;

    #[test]
    fn verified_agy_search_alone_completes_setup() {
        let hosts = super::SetupHosts {
            claude: None,
            codex: super::CodexStep::Absent,
            agy: Some(Ok(true)),
            hook_error: None,
            memory_failures: Vec::new(),
        };
        assert_eq!(hosts.verified_count(), 1);
        assert!(hosts.complete().is_ok());
    }

    #[test]
    fn three_verified_hosts_count_independently_and_agy_failure_is_nonfatal_with_claude() {
        let mut hosts = super::SetupHosts {
            claude: Some(Ok(super::ClaudeRegistration::Verified)),
            codex: super::CodexStep::Registration(super::CodexMcpOutcome::AlreadyCurrent),
            agy: Some(Ok(true)),
            hook_error: None,
            memory_failures: Vec::new(),
        };
        assert_eq!(hosts.verified_count(), 3);
        assert!(hosts.complete().is_ok());
        hosts.agy = Some(Err(anyhow::anyhow!("fixture failure")));
        assert_eq!(hosts.verified_count(), 2);
        assert!(hosts.complete().is_ok());
        assert_eq!(
            hosts.completion_headline(false),
            "Setup Complete, except agy (see step 2)"
        );
    }

    #[test]
    fn registration_arguments_must_reach_stdio_mcp() {
        for args in [
            json!(null),
            json!([]),
            json!(["--"]),
            json!(["--serve"]),
            json!(["--serve", "--watch", "--projects-dir=/tmp/project files"]),
            json!(["--db-path", "/tmp/custom db", "--limit", "4"]),
        ] {
            assert!(mcp_launch_args(&args), "{args}");
        }
        for args in [
            json!("--serve"),
            json!([1]),
            json!(["status"]),
            json!(["--version"]),
            json!(["--bench", "--serve"]),
            json!(["--watch"]),
            json!(["--import"]),
            json!(["--db-path", "--serve"]),
            json!(["--limit", "many"]),
            json!(["--serve", "--serve"]),
        ] {
            assert!(!mcp_launch_args(&args), "{args}");
        }
    }
}
