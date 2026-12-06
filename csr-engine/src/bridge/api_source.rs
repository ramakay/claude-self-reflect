//! Where an API lane finds its Anthropic key, in this order: the Keychain item
//! `csr-anthropic-api` (read by `/usr/bin/security`, as `admin_cost.rs` reads its key), then the
//! `api_key_env_file` and `api_key_var` of the lane or of the `[api]` table. The key is returned
//! to the caller to set in a child's environment. It is never put in an error, a log or argv.
use super::schema::{Api, Lane};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SERVICE: &str = "csr-anthropic-api";
pub const SETUP: &str = "csr-engine companion api setup";

/// The `security` program: `/usr/bin/security`, or `CSR_SECURITY_BIN` (a seam for tests).
pub fn security_bin() -> PathBuf {
    std::env::var_os("CSR_SECURITY_BIN")
        .filter(|v| !v.is_empty())
        .map_or_else(|| "/usr/bin/security".into(), PathBuf::from)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Keychain,
    EnvFile,
}

pub fn from_keychain(security: &Path) -> Option<String> {
    let out = Command::new(security)
        .args(["find-generic-password", "-s", SERVICE, "-w"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|k| !k.is_empty())
}

/// Whether the Keychain item exists. No `-w`, so the secret is not read and nothing can prompt.
pub fn keychain_has(security: &Path) -> bool {
    Command::new(security)
        .args(["find-generic-password", "-s", SERVICE])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The value of `var` in env-file text: `VAR=value` or `export VAR=value`, quotes stripped.
pub fn parse_env_file(text: &str, var: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let value = line.strip_prefix(var)?.trim_start().strip_prefix('=')?;
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        (!value.is_empty()).then(|| value.to_owned())
    })
}

pub fn from_env_file(home: Option<&Path>, path: &str, var: &str) -> Option<String> {
    let path = match path.strip_prefix("~/") {
        Some(rest) => home?.join(rest),
        None => PathBuf::from(path),
    };
    if !path.is_absolute() {
        return None;
    }
    parse_env_file(&std::fs::read_to_string(path).ok()?, var)
}

/// The env file and variable to try: the lane's pair, then the `[api]` table's.
pub fn env_file_of<'a>(l: &'a Lane, api: Option<&'a Api>) -> Option<(&'a str, &'a str)> {
    let pair = |f: &'a Option<String>, v: &'a Option<String>| Some((f.as_deref()?, v.as_deref()?));
    pair(&l.api_key_env_file, &l.api_key_var)
        .or_else(|| api.and_then(|a| pair(&a.api_key_env_file, &a.api_key_var)))
}

/// The key and where it came from, or `None` when no source has one.
pub fn find(
    security: &Path,
    home: Option<&Path>,
    l: &Lane,
    api: Option<&Api>,
) -> Option<(String, Source)> {
    from_keychain(security)
        .map(|k| (k, Source::Keychain))
        .or_else(|| {
            let (file, var) = env_file_of(l, api)?;
            from_env_file(home, file, var).map(|k| (k, Source::EnvFile))
        })
}

/// The key, or a plain error that names the setup step.
pub fn read(l: &Lane, api: Option<&Api>) -> Result<String> {
    read_with(&security_bin(), dirs::home_dir().as_deref(), l, api)
}

pub fn read_with(
    security: &Path,
    home: Option<&Path>,
    l: &Lane,
    api: Option<&Api>,
) -> Result<String> {
    match find(security, home, l, api) {
        Some((key, _)) => Ok(key),
        None => bail!("no Anthropic API key for this API lane: run `{SETUP}`"),
    }
}

#[cfg(test)]
#[path = "api_source_tests.rs"]
mod tests;
