//! Whether dreams go to the person's agent by themselves: `<keep>/duck-auto.json`, one answer for
//! the whole computer. Setup writes it, the panel's switch writes it, and `CSR_DUCK_AUTO_REVIEW=0`
//! wins over both. No file means on: this is the default, and the panel says so once.
use crate::companion::{paths, private};
use serde_json::json;
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const FILE: &str = "duck-auto.json";
/// The switch in the environment. `0` is off.
pub(crate) const ENV: &str = "CSR_DUCK_AUTO_REVIEW";
/// What setup and the panel say. One wording, so nobody reads two.
pub(crate) const LINE: &str = "Dreams go to your agent by themselves. In herdr they can reach \
an idle agent, 5 seconds after they appear. Elsewhere they go with your next message.";
pub(crate) const OFF_LINE: &str = "Turn it off with `csr-engine setup --dreams-to-agent off`, \
with the Auto switch on the panel's Duck card, or with CSR_DUCK_AUTO_REVIEW=0.";
/// The default, for everyone who has not said anything: the one place that decides it. False:
/// setup asks nothing and dreams wait for Ask until someone turns this on.
pub(crate) const DEFAULT_ON: bool = true;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Setting {
    pub on: bool,
    /// The person has read that it is on: setup asked them, or they closed the panel's note.
    pub told: bool,
}

pub(crate) fn off_by_env() -> bool {
    std::env::var(ENV).is_ok_and(|v| is_off(&v))
}

fn is_off(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "off" | "no" | "false"
    )
}

/// The answer on file. None: nobody and nothing has written one.
pub(crate) fn read(keep: &Path) -> Option<Setting> {
    let kept = paths::read_json(&keep.join(FILE));
    Some(Setting {
        on: kept["on"].as_bool()?,
        told: kept["told"] == true,
    })
}

pub(crate) fn write(keep: &Path, setting: Setting, from: &str) -> std::io::Result<()> {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let kept = json!({"on": setting.on, "told": setting.told, "from": from, "at": at});
    private::ensure_dir(keep, keep)?;
    private::write_atomic(&keep.join(FILE), &kept.to_string(), keep)
}

/// Setup's step. `flag` is `--dreams-to-agent on|off`; `ask` is None where nobody can answer.
/// An answer on file is kept. A file nobody confirmed leaves the panel's note to be read.
pub(crate) fn setup_step(
    keep: &Path,
    flag: Option<bool>,
    ask: Option<&mut dyn FnMut(&str) -> bool>,
    out: &mut dyn FnMut(&str),
) -> std::io::Result<bool> {
    let kept = read(keep);
    if DEFAULT_ON || flag == Some(true) || kept.is_some_and(|kept| kept.on) {
        out(LINE);
    }
    let (setting, from) = match (flag, kept, ask) {
        (Some(on), ..) => (Setting { on, told: true }, "flag"),
        _ if off_by_env() => {
            out("Off here: CSR_DUCK_AUTO_REVIEW is set.");
            return Ok(false);
        }
        (None, Some(kept), _) if kept.told => (kept, ""),
        (None, _, Some(ask)) if DEFAULT_ON => {
            let on = ask("Keep this on? [Y/n] ");
            (Setting { on, told: true }, "setup")
        }
        (None, Some(kept), _) => (kept, ""),
        (None, None, _) => {
            let (on, told) = (DEFAULT_ON, false);
            (Setting { on, told }, if on { "default" } else { "" })
        }
    };
    if !from.is_empty() {
        write(keep, setting, from)?;
    }
    if !setting.on {
        // Off is off now: also for a dream that waits already, and for a window that had its own
        // "on" from its panel.
        match super::goals::duck::off_everywhere(keep) {
            Ok(0) => {}
            Ok(_) => out("A dream that waited for your next message was taken back."),
            Err(_) => out("The Bridge is busy: a dream that waits already may still go with your next message. Run this again."),
        }
    }
    if setting.on {
        out("On. An open picture panel shows a countdown first, and Cancel stops it. Outside herdr, a line beside your message says when a dream went with it.");
        out("Claude Code in the VS Code chat and desktop app gets dreams only while a Companion panel is open.");
        out(OFF_LINE);
    } else {
        out("Off. Dreams wait for you to press Ask. Turn it on in the panel or with `csr-engine setup --dreams-to-agent on`.");
    }
    Ok(setting.on)
}
