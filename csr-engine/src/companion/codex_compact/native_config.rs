//! The native Codex post-turn setting, owned only when CSR inserted its marked line.
use crate::{
    companion::{app::compactor::rules::Setting, paths::Paths},
    process::CommandDeadline,
};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub(super) const KEY: &str = "model_post_turn_compact_threshold_percent";
const PERCENT: u64 = 70;
const MARKED: &str = "model_post_turn_compact_threshold_percent = 70 # CSR native auto-compact";
const RECEIPT: &str = ".csr-native-compact.json";

#[derive(Serialize, Deserialize)]
struct Receipt {
    line: String,
}

pub(super) fn home(paths: &Paths) -> PathBuf {
    if std::env::var_os("HOME").is_some_and(|home| Path::new(&home) == paths.home) {
        crate::hooks::install_codex::codex_home(&paths.home)
    } else {
        paths.home.join(".codex")
    }
}

fn supported(version: &str) -> Option<bool> {
    let word = version.split_whitespace().last()?;
    let (numeric, prerelease) = word.split_once('-').unwrap_or((word, ""));
    let numeric = numeric.split('+').next().unwrap_or(numeric);
    let values: Option<Vec<u64>> = numeric.split('.').map(|part| part.parse().ok()).collect();
    let values = values.filter(|parts| parts.len() == 3)?;
    let version = (values[0], values[1], values[2]);
    Some(version > (0, 156, 0) || (version == (0, 156, 0) && prerelease.is_empty()))
}

fn version_supports(codex: &Path) -> Option<bool> {
    let out = Command::new(codex)
        .arg("--version")
        .output_with_deadline(Duration::from_secs(3))
        .ok()?;
    out.status
        .success()
        .then(|| supported(&String::from_utf8_lossy(&out.stdout)))
        .flatten()
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
            bail!(
                "Codex config file is not a regular file: {}",
                path.display()
            )
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        _ => (),
    }
    Ok(Some(fs::read_to_string(path)?))
}

fn document(path: &Path, raw: &str) -> Result<toml::Value> {
    toml::from_str(raw).map_err(|_| anyhow!("Invalid TOML in {}; config kept", path.display()))
}

fn receipt(home: &Path) -> Result<Option<Receipt>> {
    let Some(raw) = read(&home.join(RECEIPT))? else {
        return Ok(None);
    };
    let receipt: Receipt = serde_json::from_str(&raw).context("invalid CSR compact receipt")?;
    if receipt.line != format!("{MARKED}\n") && receipt.line != format!("{MARKED}\r\n") {
        bail!("invalid CSR compact receipt");
    }
    Ok(Some(receipt))
}

fn lock(home: &Path) -> Result<File> {
    fs::create_dir_all(home)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(home.join(".csr-native-compact.lock"))?;
    super::lock_soon(&file).context("Codex compact configuration is busy")?;
    Ok(file)
}

fn replace(path: &Path, before: Option<&str>, after: &str) -> Result<()> {
    let temp = crate::uninstall::write_temp(path, after).map_err(anyhow::Error::msg)?;
    let result = (|| -> Result<()> {
        if read(path)?.as_deref() != before {
            bail!(
                "{} changed while it was being edited; try again",
                path.display()
            );
        }
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn backup(config: &Path, raw: &str) -> Result<PathBuf> {
    crate::uninstall::write_backup_with_tag(config, raw, "csr-native-compact")
        .map_err(anyhow::Error::msg)
}

fn remove(home: &Path, apply: bool) -> Result<Option<String>> {
    if receipt(home)?.is_none() {
        return Ok(None);
    }
    let _guard = apply.then(|| lock(home)).transpose()?;
    let Some(owned) = receipt(home)? else {
        return Ok(None);
    };
    let config = home.join("config.toml");
    let raw = read(&config)?;
    let original = raw.as_deref().unwrap_or("");
    let mut expected = document(&config, original)?;
    let owns_value = expected.get(KEY).and_then(toml::Value::as_integer) == Some(PERCENT as i64);
    let stripped = original.replacen(&owned.line, "", 1);
    if let Some(table) = expected.as_table_mut() {
        table.remove(KEY);
    }
    let owns_line = owns_value
        && original
            .split_inclusive('\n')
            .any(|line| line == owned.line.as_str())
        && document(&config, &stripped).is_ok_and(|after| after == expected);
    if !owns_line {
        if apply {
            fs::remove_file(home.join(RECEIPT))?;
        }
        return Ok(Some(format!(
            "Codex {KEY}: kept the current value in {}",
            config.display()
        )));
    }
    if !apply {
        return Ok(Some(format!(
            "Codex: would remove CSR's {KEY} from {} (backup first)",
            config.display()
        )));
    }
    let saved = backup(&config, original)?;
    replace(&config, raw.as_deref(), &stripped)?;
    fs::remove_file(home.join(RECEIPT))?;
    Ok(Some(format!(
        "Codex: removed CSR's {KEY} from {} (backup {}; applies to new threads)",
        config.display(),
        saved.display()
    )))
}

pub(super) fn sync(paths: &Paths, mode: Setting, codex: &Path) -> Result<()> {
    let home = home(paths);
    let support = if mode == Setting::Auto {
        let support = version_supports(codex);
        if support.is_none() {
            eprintln!(
                "Could not determine the Codex version. Run setup with Codex 0.156.0 or later."
            );
            return Ok(());
        }
        support
    } else {
        None
    };
    if mode != Setting::Auto || support == Some(false) {
        if let Some(line) = remove(&home, true)? {
            eprintln!("{line}");
        }
        if mode == Setting::Auto {
            eprintln!(
                "Codex native Auto requires Codex 0.156.0 or later; run setup after updating."
            );
        }
        return Ok(());
    }
    let _guard = lock(&home)?;
    let config = home.join("config.toml");
    let raw = read(&config)?;
    let original = raw.as_deref().unwrap_or("");
    if document(&config, original)?.get(KEY).is_some() {
        return Ok(());
    }
    let ending = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let line = format!("{MARKED}{ending}");
    let after = format!("{line}{original}");
    document(&config, &after)?;
    let owned = home.join(RECEIPT);
    let previous = read(&owned)?;
    receipt(&home)?;
    let saved = backup(&config, original)?;
    let record = serde_json::to_string(&Receipt { line })?;
    replace(&owned, previous.as_deref(), &record)?;
    replace(&config, raw.as_deref(), &after)?;
    eprintln!("Codex: wrote {KEY} = {PERCENT} to {} (backup {}; undo: csr-engine companion bridge codex-compact set ask; new threads)", config.display(), saved.display());
    Ok(())
}

pub(super) fn percent(home: &Path) -> Option<u64> {
    let config = home.join("config.toml");
    let raw = read(&config).ok()??;
    let doc = document(&config, &raw).ok()?;
    let value = u64::try_from(doc.get(KEY)?.as_integer()?).ok()?;
    (value <= 100).then_some(value)
}

pub(super) fn line(percent: Option<u64>) -> String {
    match percent {
        Some(0) => "Codex's configured post-turn compaction is off; new threads use this setting.".into(),
        Some(percent) => format!("Codex compacts at {percent}% · new threads use this setting; open threads may use their earlier setting."),
        None => "Codex native Auto needs Codex 0.156.0+ and setup or an Auto choice; new threads load the setting.".into(),
    }
}

pub(crate) fn uninstall_step(home: &Path, apply: bool, out: &mut Vec<String>) -> bool {
    let home = crate::hooks::install_codex::codex_home(home);
    match remove(&home, apply) {
        Ok(Some(line)) => {
            out.push(line);
            true
        }
        Ok(None) => true,
        Err(error) => {
            out.push(format!("Codex native compact config: {error}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_setting_version_boundary() {
        assert_eq!(supported("codex-cli 0.155.9"), Some(false));
        assert_eq!(supported("codex-cli 0.156.0-alpha.6"), Some(false));
        assert_eq!(supported("codex-cli 0.156.0"), Some(true));
        assert_eq!(supported("codex-cli 0.180.0"), Some(true));
        assert_eq!(supported("unknown"), None);
    }

    #[test]
    fn undo_requires_receipt_and_removes_only_the_owned_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let line = format!("{MARKED}\r\n");
        let original = "# comment\r\n[features]\r\nhooks = true\r\n";
        let raw = format!("{line}{original}");
        fs::write(&path, &raw).unwrap();
        assert_eq!(remove(dir.path(), true).unwrap(), None);
        fs::write(
            dir.path().join(RECEIPT),
            serde_json::to_string(&Receipt { line }).unwrap(),
        )
        .unwrap();
        assert!(remove(dir.path(), false).unwrap().is_some());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        assert!(remove(dir.path(), true).unwrap().is_some());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
}
