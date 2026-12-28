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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_settings_backup_failure_preserves_original_and_reports_once() {
        use std::os::unix::fs::symlink;

        let home = tempfile::tempdir().unwrap();
        let settings = setup_agy::settings_file(home.path());
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        // The target fits, but adding the backup suffix exceeds the filename limit.
        let target = home.path().join("a".repeat(250));
        let original = r#"{"theme":"dark"}"#;
        fs::write(&target, original).unwrap();
        symlink(&target, &settings).unwrap();

        let mut notices = Vec::new();
        install_with_notice(
            home.path(),
            &home.path().join(".codex"),
            &std::env::current_exe().unwrap(),
            &[Provider::Agy],
            |notice| {
                notices.push(notice.to_owned());
            },
        );
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("could not back up"));
        assert_eq!(fs::read_link(&settings).unwrap(), target);
        assert!(
            fs::read_to_string(&target).unwrap() == original,
            "vendor settings"
        );
    }

    #[test]
    fn agy_invalid_settings_are_untouched_and_reported_once() {
        let home = tempfile::tempdir().unwrap();
        let settings = setup_agy::settings_file(home.path());
        let parent = settings.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        for original in [r#"{ /* dotfiles comment */ }"#, ""] {
            fs::write(&settings, original).unwrap();
            let mut notices = Vec::new();
            install_with_notice(
                home.path(),
                &home.path().join(".codex"),
                &std::env::current_exe().unwrap(),
                &[Provider::Agy],
                |notice| {
                    notices.push(notice.to_owned());
                },
            );
            assert_eq!(notices.len(), 1);
            assert!(notices[0].contains("is not valid JSON"));
            assert!(notices[0].contains(&settings.display().to_string()));
            assert!(
                fs::read_to_string(&settings).unwrap() == original,
                "vendor settings"
            );
            assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
        }
    }

    #[test]
    fn bridge_vendor_hook_failure_warns_once_and_other_vendor_still_installs() {
        let home = tempfile::tempdir().unwrap();
        let config = setup_agy::agy_config_dir(home.path());
        fs::create_dir_all(&config).unwrap();
        let broken = config.join("hooks.json");
        fs::write(&broken, "invalid fixture JSON").unwrap();
        let codex = home.path().join(".codex");
        fs::create_dir(&codex).unwrap();
        fs::write(codex.join("hooks.json"), "invalid fixture JSON").unwrap();
        let vendors = [Provider::Codex, Provider::Agy];
        let mut notices = Vec::new();
        let executable = std::env::current_exe().unwrap();
        let binary = executable.as_path();
        install_with_notice(home.path(), &codex, binary, &vendors, |notice| {
            notices.push(notice.to_owned());
        });
        assert_eq!(notices.len(), 2);
        for (notice, file) in notices
            .iter()
            .zip([codex.join("hooks.json"), broken.clone()])
        {
            assert_eq!(notice.lines().count(), 1);
            assert!(notice.starts_with("Warning:"));
            assert!(notice.contains(&file.display().to_string()));
            assert!(notice.contains("not valid JSON"));
        }
        assert_eq!(fs::read_to_string(&broken).unwrap(), "invalid fixture JSON");
        fs::remove_file(&broken).unwrap();
        install_with_notice(home.path(), &codex, binary, &vendors, |_| {});
        assert!(broken.is_file(), "an earlier vendor error stopped setup");
    }
}
