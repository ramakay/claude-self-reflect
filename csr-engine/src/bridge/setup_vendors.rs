//! Shared vendor disclosure, hook installation and upgrade notices.
use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{companion::private, hooks::install_codex};

use super::{item::Provider, scope, setup_agy, setup_codex_approvals};

pub(crate) const DISCLOSURE: &str = "The live bridge shares summaries, edit diffs, written file contents, transcript excerpts and tool output between agent sessions in the same git repository.";
pub(crate) const SCRUB_NOTICE: &str =
    "Secrets are scrubbed locally first. CSR_NO_BRIDGE=1 turns the bridge off.";
const OPT_IN: &str = "Run `csr-engine companion bridge on` to approve.";

pub(crate) fn pending(vendors: &[Provider], approved: &[Provider]) -> Vec<Provider> {
    vendors
        .iter()
        .copied()
        .filter(|vendor| !approved.contains(vendor))
        .collect()
}

pub(crate) fn install(home: &Path, binary: &Path, vendors: &[Provider]) {
    let codex_dir = install_codex::codex_home(home);
    install_with_notice(home, &codex_dir, binary, vendors, |notice| {
        eprintln!("  {notice}");
    });
}

/// The hook files [`install_with_notice`] writes for `vendors` (Claude Code gets none: the bridge
/// uses the hooks setup already installs). Same path functions as the writers.
pub(crate) fn hook_files(home: &Path, codex_dir: &Path, vendors: &[Provider]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if vendors.contains(&Provider::Codex) {
        files.push(install_codex::hooks_file(codex_dir));
    }
    if vendors.contains(&Provider::Agy) {
        files.push(setup_agy::hooks_file(home));
    }
    files
}

/// The MCP server and permissions files [`install_with_notice`] writes for `vendors` (agy only).
pub(crate) fn mcp_files(home: &Path, vendors: &[Provider]) -> Vec<PathBuf> {
    if vendors.contains(&Provider::Agy) {
        vec![
            setup_agy::mcp_file(home),
            setup_agy::settings_file(home),
            setup_agy::permission_receipt(home),
            setup_agy::permission_lock_path(home),
        ]
    } else {
        Vec::new()
    }
}

pub(crate) fn install_with_notice(
    home: &Path,
    codex_dir: &Path,
    binary: &Path,
    vendors: &[Provider],
    mut notice: impl FnMut(&str),
) {
    if vendors.contains(&Provider::Codex) {
        match install_codex::install_into(codex_dir, binary) {
            Ok(true) => notice(install_codex::TRUST_NOTICE),
            Ok(false) => {}
            Err(error) => notice(&warning(&error)),
        }
        if !scope::kill_switched() {
            setup_codex_approvals::ensure_with_notice(
                &codex_dir.join("config.toml"),
                binary,
                &mut notice,
            );
        }
    }
    if vendors.contains(&Provider::Agy) {
        match setup_agy::install_into(home, binary) {
            Ok(report) if report.foreign_server => notice(&format!(
                "Skipped agy bridge setup. A foreign '{}' server is registered in {}.",
                setup_agy::AGY_MCP_NAME,
                setup_agy::mcp_file(home).display()
            )),
            Ok(_) => notice(setup_agy::AGY_RESTART_NOTICE),
            Err(error) => notice(&warning(&error)),
        }
    }
}

fn warning(error: &anyhow::Error) -> String {
    let line = format!("{error:#}").replace(['\n', '\r'], " ");
    format!("Warning: bridge vendor setup failed. {line}")
}

pub(crate) fn pending_notice(vendors: &[Provider]) -> String {
    format!(
        "Bridge approval pending for {}. {OPT_IN}",
        scope::vendor_disclosure(vendors)
    )
}

const NOTICE_DIR: &str = "bridge-vendor-notices";

pub(crate) fn queue_notice(keep: &Path, vendors: &[Provider]) {
    let dir = keep.join(NOTICE_DIR);
    for vendor in vendors {
        let path = dir.join(vendor.as_str());
        if !path.with_extension("shown").exists() && !path.exists() {
            let _ = private::write_atomic(&path, "", keep);
        }
    }
}

pub(crate) fn take_notice(keep: &Path) -> Option<String> {
    let dir = keep.join(NOTICE_DIR);
    if !dir.is_dir() || !scope::is_enabled(keep) {
        return None;
    }
    let seen: Vec<_> = [Provider::Claude, Provider::Codex, Provider::Agy]
        .into_iter()
        .filter(|vendor| {
            let path = dir.join(vendor.as_str());
            let shown = path.with_extension("shown");
            !shown.exists() && fs::rename(path, shown).is_ok()
        })
        .collect();
    if seen.is_empty() {
        return None;
    }
    let still_pending = pending(&seen, &scope::consented_vendors(keep));
    let added = pending(&seen, &still_pending);
    let mut parts = Vec::new();
    if !added.is_empty() {
        parts.push(format!(
            "Bridge approved for {}.",
            scope::vendor_disclosure(&added)
        ));
    }
    if !still_pending.is_empty() {
        parts.push(pending_notice(&still_pending));
    }
    Some(parts.join(" "))
}
