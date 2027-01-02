//! Same-account readers for vendor sessions. A recorded external reader choice takes precedence.
use super::{routing::Lane, Paths};
use crate::bridge::item::Provider;
use crate::companion::{agy, paths, private};

pub(super) fn lane(sid: &str) -> Option<Lane> {
    match paths::vendor_session(sid)?.0 {
        Provider::Codex => Some(Lane::CodexSol),
        Provider::Pi => None,
        Provider::Agy => Some(Lane::Neon),
        Provider::Claude => None,
    }
}

pub(super) fn chosen(paths: &Paths, sid: &str) -> bool {
    lane(sid).is_some() && !super::selected(paths)
}

fn switch(paths: &Paths, provider: Provider) -> std::path::PathBuf {
    paths
        .keep
        .join(format!("what-if-{}.json", provider.as_str()))
}

/// On because someone turned it on, not by default: only then does the switch file say so.
pub(crate) fn turned_on(paths: &Paths, provider: Provider) -> bool {
    switch(paths, provider).is_file() && enabled(paths, provider)
}

pub(crate) fn enabled(paths: &Paths, provider: Provider) -> bool {
    let file = switch(paths, provider);
    match std::fs::symlink_metadata(&file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Ok(metadata) if metadata.is_file() => {
            std::fs::read(&file)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<bool>(&bytes).ok())
                == Some(true)
        }
        _ => false,
    }
}

pub(crate) fn set(paths: &Paths, provider: Provider, on: bool) -> std::io::Result<()> {
    clear_setup_owner(paths, provider)?;
    write_switch(paths, provider, on)
}

fn setup_owner(paths: &Paths, provider: Provider) -> std::path::PathBuf {
    paths
        .keep
        .join(format!("what-if-{}-setup-off", provider.as_str()))
}

fn clear_setup_owner(paths: &Paths, provider: Provider) -> std::io::Result<()> {
    private::ensure_dir(&paths.keep, &paths.keep)?;
    match std::fs::remove_file(setup_owner(paths, provider)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn write_switch(paths: &Paths, provider: Provider, on: bool) -> std::io::Result<()> {
    private::write_atomic(
        &switch(paths, provider),
        if on { "true" } else { "false" },
        &paths.keep,
    )
}

/// Restore a vendor switch on yes if setup was the reason it was turned off.
pub(crate) fn setup_consent(
    paths: &Paths,
    provider: Provider,
    granted: bool,
) -> std::io::Result<()> {
    if granted {
        if setup_owner(paths, provider).try_exists()? {
            write_switch(paths, provider, true)?;
            clear_setup_owner(paths, provider)?;
        }
    } else {
        if enabled(paths, provider) {
            private::write_atomic(&setup_owner(paths, provider), "true", &paths.keep)?;
        }
        write_switch(paths, provider, false)?;
    }
    Ok(())
}

pub(super) fn authorized(paths: &Paths, sid: &str, reader: Lane) -> bool {
    let Some((provider, _)) = paths::vendor_session(sid) else {
        return false;
    };
    chosen(paths, sid)
        && lane(sid) == Some(reader)
        && enabled(paths, provider)
        && !crate::redact::scrub_disabled()
        && !crate::daemon::dream_cadence::dreaming_disabled()
        && (provider != Provider::Agy || agy::enabled())
        && (provider != Provider::Codex || std::env::var("CSR_NO_CODEX_MCP").as_deref() != Ok("1"))
}

pub(super) fn codex_signed_in(paths: &Paths) -> bool {
    let home = crate::hooks::install_codex::codex_home(&paths.home);
    let auth = paths::read_json(&home.join("auth.json"));
    matches!(
        auth["auth_mode"].as_str(),
        Some("chatgpt" | "chatgptAuthTokens") | None
    ) && auth["tokens"]["access_token"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
}

pub(super) fn label(sid: &str) -> &'static str {
    match lane(sid) {
        Some(Lane::CodexSol) => "Codex",
        Some(Lane::Neon) => "agy",
        _ => "Claude",
    }
}

/// Run outside the hook's standard streams and terminal. No model or transcript is read by the
/// hook itself. The worker rechecks every switch, quota and session lock before using the plan.
pub(crate) fn spawn_turn_end(provider: Provider, id: &str, cwd: &str) -> anyhow::Result<()> {
    use std::{
        os::unix::process::CommandExt,
        path::Path,
        process::{Command, Stdio},
    };
    let paths = Paths::from_env();
    let sid = format!("{}:{id}", provider.as_str());
    let Some(reader) = lane(&sid) else {
        return Ok(());
    };
    let cwd = Path::new(cwd);
    if !authorized(&paths, &sid, reader)
        || !cwd.is_absolute()
        || crate::bridge::scope::is_neon_workspace(&paths.keep, cwd)
        || std::env::var_os("CSR_BRIDGE_RUN").is_some()
        || std::env::var("CSR_DISABLE_RECURSIVE_HOOKS").as_deref() == Ok("1")
    {
        return Ok(());
    }
    let mut command = Command::new(std::env::current_exe()?);
    for key in [
        "HERDR_PANE_ID",
        "HERDR_SOCKET_PATH",
        "HERDR_TAB_ID",
        "HERDR_WORKSPACE_ID",
    ] {
        command.env_remove(key);
    }
    command
        .args([
            "companion",
            "reader",
            "turn-look",
            "--session",
            &sid,
            "--repo",
        ])
        .arg(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir("/");
    // SAFETY: setsid is async-signal-safe and only affects the child.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = command.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod setting_tests {
    use super::*;

    #[test]
    fn setup_no_disables_both_and_yes_restores_only_setup_owned_switches() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path().to_path_buf());
        set(&paths, Provider::Agy, false).unwrap();
        for provider in [Provider::Codex, Provider::Agy] {
            setup_consent(&paths, provider, false).unwrap();
            assert!(!enabled(&paths, provider));
            setup_consent(&paths, provider, true).unwrap();
        }
        assert!(enabled(&paths, Provider::Codex));
        assert!(!enabled(&paths, Provider::Agy));
        setup_consent(&paths, Provider::Codex, false).unwrap();
        set(&paths, Provider::Codex, false).unwrap();
        setup_consent(&paths, Provider::Codex, true).unwrap();
        assert!(!enabled(&paths, Provider::Codex));
    }

    #[test]
    fn present_invalid_setting_is_off_but_missing_defaults_on() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path().to_path_buf());
        std::fs::create_dir_all(&paths.keep).unwrap();
        for provider in [Provider::Codex, Provider::Agy] {
            let path = paths
                .keep
                .join(format!("what-if-{}.json", provider.as_str()));
            assert!(enabled(&paths, provider));
            for malformed in ["", "{", "null", "\"true\"", "{}"] {
                std::fs::write(&path, malformed).unwrap();
                assert!(!enabled(&paths, provider), "{provider:?}: {malformed:?}");
            }
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
            assert!(!enabled(&paths, provider));
            std::fs::remove_dir(&path).unwrap();
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(path.with_extension("missing"), &path).unwrap();
                assert!(!enabled(&paths, provider));
                std::fs::remove_file(&path).unwrap();
            }
            set(&paths, provider, true).unwrap();
            assert!(enabled(&paths, provider));
            set(&paths, provider, false).unwrap();
            assert!(!enabled(&paths, provider));
        }
    }
}
