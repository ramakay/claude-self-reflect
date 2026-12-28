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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pmset_names_the_battery_in_its_first_line() {
        assert!(pmset_says_battery(
            "Now drawing from 'Battery Power'\n -InternalBattery-0\t61%; discharging\n"
        ));
        assert!(!pmset_says_battery(
            "Now drawing from 'AC Power'\n -InternalBattery-0\t100%; charged\n"
        ));
        assert!(!pmset_says_battery(""));
    }

    #[test]
    fn linux_is_on_battery_only_when_it_discharges_with_no_mains() {
        let dir = tempfile::tempdir().unwrap();
        let supply = |name: &str, files: &[(&str, &str)]| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            for (file, text) in files {
                std::fs::write(path.join(file), format!("{text}\n")).unwrap();
            }
        };
        assert!(!sysfs_says_battery(dir.path()), "a desktop");
        supply(
            "hid-mouse",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("scope", "Device"),
            ],
        );
        assert!(!sysfs_says_battery(dir.path()), "only a mouse");
        supply("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        supply("AC", &[("type", "Mains"), ("online", "0")]);
        assert!(sysfs_says_battery(dir.path()));
        supply("AC", &[("type", "Mains"), ("online", "1")]);
        assert!(!sysfs_says_battery(dir.path()));
        assert!(!sysfs_says_battery(Path::new("/nowhere")));
    }
}
