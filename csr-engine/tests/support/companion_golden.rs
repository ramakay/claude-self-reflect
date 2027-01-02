//! Golden-file helper for `tests/companion.rs`, moved out to keep that file
//! under the line ratchet.

/// A terminal that shows pictures, and the classic panel in it: these cases are the classic
/// panel's. `tests/companion_panel.rs` runs the picture panel and the choice between the two.
pub const KITTY: [(&str, &str); 2] = [
    ("TERM_PROGRAM", "kitty"),
    ("CSR_COMPANION_RENDERER", "classic"),
];
