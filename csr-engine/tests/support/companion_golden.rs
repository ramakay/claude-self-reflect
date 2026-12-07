//! Golden-file helper for `tests/companion.rs`, moved out to keep that file
//! under the line ratchet.
use std::{fs, path::PathBuf};

/// Read the golden at `path`; with `CSR_COMPANION_UPDATE` set, write `actual` there first.
pub fn golden(path: PathBuf, actual: &str) -> String {
    if std::env::var_os("CSR_COMPANION_UPDATE").is_some() {
        fs::write(&path, actual).unwrap();
    }
    fs::read_to_string(path).unwrap()
}
