//! Local memory preferences, independent of Bridge consent and permissions.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::{bridge::item::Provider, companion::private};

fn path(keep: &Path, provider: Provider) -> PathBuf {
    keep.join(format!("host-memory-{}.off", provider.as_str()))
}

pub(crate) fn is_off(keep: &Path, provider: Provider) -> bool {
    path(keep, provider).exists()
}

pub(crate) fn set_off(keep: &Path, provider: Provider, off: bool) -> io::Result<()> {
    let file = path(keep, provider);
    if off {
        private::write_atomic(&file, "off\n", keep)
    } else {
        match fs::remove_file(file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

pub(crate) fn uninstall(
    home: &Path,
    provider: Provider,
    apply: bool,
    out: &mut Vec<String>,
) -> bool {
    let keep = home.join(".claude-self-reflect/csr-companion");
    if !is_off(&keep, provider) {
        return true;
    }
    let verb = if apply { "removed" } else { "would remove" };
    if apply {
        if let Err(error) = set_off(&keep, provider, false) {
            out.push(format!(
                "{} local memory choice: {error}",
                provider.display_name()
            ));
            return false;
        }
    }
    out.push(format!(
        "{} local memory: {verb} saved off choice",
        provider.display_name()
    ));
    true
}
