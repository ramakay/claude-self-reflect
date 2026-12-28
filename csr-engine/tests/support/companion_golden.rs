//! Golden-file helper for `tests/companion.rs`, moved out to keep that file
//! under the line ratchet.
use std::{fs, path::PathBuf};

/// A terminal that shows pictures, and the classic panel in it: these cases are the classic
/// panel's. `tests/companion_panel.rs` runs the picture panel and the choice between the two.
pub const KITTY: [(&str, &str); 2] = [
    ("TERM_PROGRAM", "kitty"),
    ("CSR_COMPANION_RENDERER", "classic"),
];

/// Read the golden at `path`; with `CSR_COMPANION_UPDATE` set, write `actual` there first.
pub fn golden(path: PathBuf, actual: &str) -> String {
    if std::env::var_os("CSR_COMPANION_UPDATE").is_some() {
        fs::write(&path, actual).unwrap();
    }
    fs::read_to_string(path).unwrap()
}
