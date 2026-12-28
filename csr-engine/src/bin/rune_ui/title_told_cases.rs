//! What the bar says after a press on the copy icon: the truth about the clipboard, for as long as
//! it takes to read. The clipboard here is a program of the test's own, first on the PATH.
use super::title_cases::{alone, Bar, SIZES};
#[cfg(target_os = "macos")]
use super::title_cases::{TITLE, WORK};
use super::*;
use csr_engine::companion::clipboard;

/// A `pbcopy` of our own, which keeps what it gets in `clip` and ends with `code`.
fn own_clipboard(dir: &std::path::Path, code: u8) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let (program, clip) = (dir.join("pbcopy"), dir.join("clip"));
    let script = format!("#!/bin/sh\n/bin/cat > '{}'\nexit {code}\n", clip.display());
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The one other program that a pane needs here. Never the machine's own `pbcopy`.
    let _ = std::os::unix::fs::symlink("/usr/bin/git", dir.join("git"));
    // This process runs this one case, and no other thread reads its environment now.
    env::set_var("PATH", dir);
    clip
}
/// The press as the pane's loop does it.
fn copy(bar: &mut Bar) -> CopyEnd {
    let cell = bar.cells("title-copy")[0];
    let text = bar.press(cell).expect("something to copy");
    let end = clipboard::copy(&text);
    bar.pane.copied(end);
    bar.settle();
    end
}

#[cfg(target_os = "macos")]
#[test]
fn copied_is_said_for_a_moment_when_the_clipboard_has_it() {
    let name = "copied_is_said_for_a_moment_when_the_clipboard_has_it";
    alone("title_told_cases", name, || {
        for name in ["SSH_CONNECTION", "SSH_TTY"] {
            env::remove_var(name);
        }
        let dir = tempfile::tempdir().unwrap();
        let clip = own_clipboard(dir.path(), 0);
        for size in SIZES {
            let mut bar = Bar::titled(size);
            let title = bar.rect("title-name");
            let (waits, work) = (bar.rect("title-waits"), bar.rect("title-work"));
            assert_eq!(copy(&mut bar), CopyEnd::Copied);
            // Where the name of the work is wider than "Copied", nothing moves.
            if work.is_some_and(|[_, _, w, _]| w > 45.) {
                assert_eq!(bar.rect("title-waits"), waits, "{size:?}: the line jumps");
            }
            let kept = std::fs::read_to_string(&clip).unwrap();
            let whole = format!("{TITLE}\nsess-now\nBridge address: {TITLE} (SendMessage)");
            assert_eq!(kept, whole, "{size:?}");
            assert_eq!(bar.words("title-told").as_deref(), Some("Copied"));
            assert!(bar.rect("title-work").is_none(), "in its place");
            assert_eq!(bar.rect("title-name"), title, "the title stands still");
            // The loop comes back by itself, and then the words are over.
            let left = bar.pane.rt.state.copy_left().unwrap();
            assert!(left <= Duration::from_millis(1500), "{left:?}");
            let from = Instant::now();
            let ((cols, rows), seen) = (size, bar.pane.size);
            while bar.pane.rt.state.title_copy.is_some() {
                let next = bar.pane.animating().expect("a next look");
                std::thread::sleep(next);
                // Every read of the data ends with the terminal's own cell, and a test has no
                // terminal: without this the page turns narrow.
                kitty::set_cell_override(Some((26, 58)));
                bar.pane.draw(cols, rows, false, false);
                assert!(bar.pane.size == seen, "{size:?}: another size");
                assert!(from.elapsed() < Duration::from_secs(9), "it stays");
            }
            assert!(from.elapsed() >= Duration::from_millis(900), "gone at once");
            bar.settle();
            assert!(bar.rect("title-told").is_none());
            if size.0 != 30 {
                let (work, at) = (bar.words("title-work"), bar.rect("title-work"));
                let said = format!("{size:?} {work:?} {at:?} in\n{}", bar.bar());
                let work = work.unwrap_or_else(|| panic!("no name again: {said}"));
                assert!(WORK.starts_with(work.trim_end_matches('…')), "{said}");
            }
        }
    });
}

#[test]
fn copied_is_never_said_when_nothing_arrived() {
    let name = "copied_is_never_said_when_nothing_arrived";
    alone("title_told_cases", name, || {
        let dir = tempfile::tempdir().unwrap();
        own_clipboard(dir.path(), 1);
        let says = |bar: &mut Bar, words: &str| {
            assert_eq!(bar.words("title-told").as_deref(), Some(words));
            assert!(!bar.words("title-line").unwrap().contains("Copied"));
        };
        let mut bar = Bar::titled(SIZES[0]);
        if cfg!(target_os = "macos") {
            for name in ["SSH_CONNECTION", "SSH_TTY"] {
                env::remove_var(name);
            }
            assert_eq!(copy(&mut bar), CopyEnd::Failed);
            says(&mut bar, "Copy failed");
            // No such program at all.
            std::fs::remove_file(dir.path().join("pbcopy")).unwrap();
            assert_eq!(copy(&mut bar), CopyEnd::Failed);
            says(&mut bar, "Copy failed");
            // Over ssh this machine's clipboard is not the person's: the terminal was asked.
            own_clipboard(dir.path(), 0);
            env::set_var("SSH_CONNECTION", "10.0.0.2 50000 10.0.0.3 22");
        }
        assert_eq!(copy(&mut bar), CopyEnd::Sent);
        says(&mut bar, "Copy sent");
        // Switched off: nothing is put out, and the bar says so.
        env::set_var("CSR_RUNE_COPY", "0");
        let cell = bar.cells("title-copy")[0];
        assert_eq!(bar.press(cell), None);
        bar.settle();
        says(&mut bar, "Copy off");
    });
}
