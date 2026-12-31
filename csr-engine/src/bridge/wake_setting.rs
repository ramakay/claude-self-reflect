//! The owner's machine-wide choice for automatic Bridge wakes.
use crate::companion::{paths, private};
use serde_json::json;
use std::path::Path;

const FILE: &str = "bridge-wake.json";
pub(crate) const ENV: &str = "CSR_BRIDGE_AUTO_WAKE";

pub(crate) fn enabled(keep: &Path) -> bool {
    enabled_with_env(keep, std::env::var(ENV).ok().as_deref())
}

fn enabled_with_env(keep: &Path, value: Option<&str>) -> bool {
    value != Some("0")
        && paths::read_json(&keep.join(FILE))["on"]
            .as_bool()
            .unwrap_or(true)
}

pub(crate) fn write(keep: &Path, on: bool) -> std::io::Result<()> {
    private::ensure_dir(keep, keep)?;
    private::write_atomic(&keep.join(FILE), &json!({"on": on}).to_string(), keep)
}

pub(crate) fn line(keep: &Path) -> &'static str {
    if enabled(keep) {
        "Auto Bridge wake: on"
    } else {
        "Auto Bridge wake: off"
    }
}

#[cfg(test)]
#[path = "wake_setting_tests.rs"]
mod tests;
