//! Whether this machine runs on its battery. A first build of hours does not
//! make vectors then. A power state that cannot be read counts as mains power.

use std::path::Path;

/// What `pmset -g batt` of macOS says first: `Now drawing from 'Battery Power'`.
fn pmset_says_battery(text: &str) -> bool {
    text.lines()
        .next()
        .is_some_and(|line| line.contains("'Battery Power'"))
}

/// Linux: a battery discharges and no mains supply is plugged in.
fn sysfs_says_battery(supplies: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(supplies) else {
        return false;
    };
    let mut discharging = false;
    for entry in entries.flatten() {
        let read = |name: &str| {
            std::fs::read_to_string(entry.path().join(name))
                .map(|text| text.trim().to_owned())
                .unwrap_or_default()
        };
        // A mouse or headset has a battery of its own.
        if read("scope") == "Device" {
            continue;
        }
        match read("type").as_str() {
            "Battery" => discharging |= read("status") == "Discharging",
            _ if read("online") == "1" => return false,
            _ => {}
        }
    }
    discharging
}

pub(crate) fn on_battery() -> bool {
    if cfg!(target_os = "macos") {
        std::process::Command::new("/usr/bin/pmset")
            .args(["-g", "batt"])
            .output()
            .is_ok_and(|out| pmset_says_battery(&String::from_utf8_lossy(&out.stdout)))
    } else {
        sysfs_says_battery(Path::new("/sys/class/power_supply"))
    }
}
