//! Light or dark, kept from one start of the panel to the next.
//!
//! `CSR_COMPANION_THEME=light` or `dark` decides at a start. Without it the last choice made in
//! any panel counts, and without one of those the panel is light. A panel that is open keeps its
//! own look: it starts itself again to rest, to wake and for a new engine, so each one also keeps
//! what it shows now, under its process. Whatever cannot be read counts as not there.
use csr_engine::{bridge::scope, companion::private};
use std::path::{Path, PathBuf};

/// The switch the classic panel reads too.
pub(super) const SWITCH: &str = "CSR_COMPANION_THEME";
/// The last choice, one word.
const LAST: &str = "look";
/// What each open panel shows, a file for each.
const OPEN: &str = "open";

#[derive(Default)]
pub(super) struct LastLook {
    /// The panel's own small state, and the folder that is private around it. None: keep nothing.
    dir: Option<(PathBuf, PathBuf)>,
    /// This process: its number and when it began. The number alone is used again.
    me: String,
}

fn started(pid: u32) -> Option<i64> {
    let chain = scope::ancestor_chain(pid);
    chain.first().map(|p| p.started_at_us)
}
fn dark_word(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "dark" => Some(true),
        "light" => Some(false),
        _ => None,
    }
}
fn read(path: &Path) -> Option<bool> {
    // One word: a link, a pipe or a long file is not ours.
    let about = path.symlink_metadata().ok()?;
    if !about.is_file() || about.len() > 64 {
        return None;
    }
    dark_word(&std::fs::read_to_string(path).ok()?)
}

impl LastLook {
    /// `dir` is the panel's folder, `keep` the companion's around it.
    pub(super) fn new(dir: Option<(PathBuf, PathBuf)>) -> Self {
        let pid = std::process::id();
        Self {
            dir,
            me: format!("{pid}.{}", started(pid).unwrap_or(0)),
        }
    }
    /// Whether this start is a dark one.
    pub(super) fn dark(&self, switch: Option<&str>) -> bool {
        let kept = |name: &str| {
            let (dir, _) = self.dir.as_ref()?;
            read(&dir.join(name))
        };
        // The same panel again, not a new one: it goes on as it was.
        kept(&format!("{OPEN}/{}", self.me))
            .or_else(|| switch.and_then(dark_word))
            .or_else(|| kept(LAST))
            .unwrap_or(false)
    }
    /// Remember what this panel shows, and for the next start what a person `chose`.
    pub(super) fn keep(&self, dark: bool, chose: bool) {
        let Some((dir, root)) = &self.dir else {
            return;
        };
        let word = if dark { "dark\n" } else { "light\n" };
        let open = dir.join(OPEN);
        // A look that cannot be kept is a small loss: the panel goes on.
        let _ = private::write_atomic(&open.join(&self.me), word, root);
        if chose {
            let _ = private::write_atomic(&dir.join(LAST), word, root);
        } else {
            sweep(&open);
        }
    }
}
/// Take out the files of panels that ended.
fn sweep(open: &Path) {
    let files = std::fs::read_dir(open).into_iter().flatten().flatten();
    for file in files.take(500) {
        let name = file.file_name();
        let who = name.to_str().and_then(|n| n.split_once('.'));
        let Some((pid, at)) = who.and_then(|(p, at)| Some((p.parse().ok()?, at.parse().ok()?)))
        else {
            continue;
        };
        if started(pid) != Some(at) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(root: &Path, me: &str) -> LastLook {
        LastLook {
            dir: Some((root.join("panel"), root.to_owned())),
            me: me.into(),
        }
    }

    #[test]
    fn the_switch_wins_then_the_last_choice_then_light() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let start = |me: &str, switch| panel(root, me).dark(switch);
        assert!(!start("1.1", None), "light, as before");
        panel(root, "1.1").keep(true, true);
        assert!(start("2.1", None), "the last choice");
        assert!(!start("2.1", Some("light")), "the switch wins");
        panel(root, "1.1").keep(false, true);
        assert!(!start("2.1", None));
        assert!(start("2.1", Some(" Dark ")));
        // The switch says nothing with another word.
        for odd in ["auto", "", "sepia"] {
            assert!(!start("2.1", Some(odd)));
        }
    }

    #[test]
    fn the_last_press_counts_and_open_panels_stay_as_they_are() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        // The first is this process: a start takes out the files of ended ones.
        let one = LastLook::new(Some((root.join("panel"), root.to_owned())));
        one.keep(false, false);
        let two = panel(root, "2.2");
        two.keep(true, true);
        assert!(!one.dark(None), "it starts itself again and stays light");
        assert!(two.dark(Some("light")), "its own choice stays too");
        assert!(panel(root, "3.3").dark(None), "the next one is dark");
        one.keep(false, true);
        assert!(!panel(root, "4.4").dark(None), "the last press wins");
    }

    #[test]
    fn what_cannot_be_read_is_light_and_no_error() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let last = root.join("panel").join(LAST);
        std::fs::create_dir(root.join("panel")).unwrap();
        for odd in [&b"purple"[..], b"\xff\xfe", b"", &[b'd'; 9000]] {
            std::fs::write(&last, odd).unwrap();
            assert!(!panel(root, "1.1").dark(None));
        }
        std::fs::remove_file(&last).unwrap();
        std::fs::create_dir(&last).unwrap();
        assert!(!panel(root, "1.1").dark(None));
        // Nor can it be written there: the panel goes on.
        panel(root, "1.1").keep(true, true);
        let nowhere = LastLook::new(None);
        nowhere.keep(true, true);
        assert!(!nowhere.dark(None));
    }

    #[test]
    fn the_files_of_ended_panels_go() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let dir = (root.join("panel"), root.to_owned());
        let me = LastLook::new(Some(dir));
        panel(root, &format!("{}.77", std::process::id())).keep(true, false);
        panel(root, "999999.1").keep(true, false);
        me.keep(true, false);
        let left = std::fs::read_dir(root.join("panel/open")).unwrap();
        let left: Vec<_> = left.map(|f| f.unwrap().file_name()).collect();
        assert_eq!(left, [std::ffi::OsStr::new(&me.me)]);
    }
}
