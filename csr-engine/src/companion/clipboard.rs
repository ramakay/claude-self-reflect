//! The clipboard, for whatever the pane copies: an OSC 52 sequence, which a terminal passes on (the
//! only way that reaches a person over ssh), and `pbcopy` on a Mac, where herdr may not pass it.
//! Only `pbcopy` answers, so only it can say that a copy arrived.
use std::{
    io::Write,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// How a copy ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyEnd {
    /// This machine's clipboard has it.
    Copied,
    /// The terminal was asked to take it. Terminals do not say whether they did.
    Sent,
    Failed,
}

/// The program answers in milliseconds, and the pane waits for it.
const WAIT: Duration = Duration::from_secs(2);

/// Put `text` on the clipboard, both ways.
pub fn copy(text: &str) -> CopyEnd {
    use base64::Engine;
    let coded = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = std::io::stdout().lock();
    let asked = write!(out, "\x1b]52;c;{coded}\x07").and_then(|()| out.flush());
    drop(out);
    let taken = cfg!(target_os = "macos").then(|| hand_to("pbcopy", text));
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    ended(
        asked.is_ok(),
        taken,
        set("SSH_CONNECTION") || set("SSH_TTY"),
    )
}

/// `asked`: the sequence went to the terminal. `taken`: what the clipboard program said, where
/// there is one. `remote`: that program's clipboard is not the one of the person who looks on.
fn ended(asked: bool, taken: Option<bool>, remote: bool) -> CopyEnd {
    match taken {
        Some(true) if !remote => CopyEnd::Copied,
        // A program that failed here is a failure: the sequence alone proves nothing.
        Some(false) if !remote => CopyEnd::Failed,
        _ if asked => CopyEnd::Sent,
        _ => CopyEnd::Failed,
    }
}

/// Whether `program` took all of `text` and ended well, in time.
fn hand_to(program: &str, text: &str) -> bool {
    let started = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = started else {
        return false;
    };
    // Closed at the end of the statement: that is the end of the text.
    let sent = (child.stdin.take()).is_some_and(|mut pipe| pipe.write_all(text.as_bytes()).is_ok());
    let from = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(end)) => return end.success() && sent,
            Ok(None) if from.elapsed() < WAIT => thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_is_said_only_when_a_clipboard_said_so() {
        use CopyEnd::{Copied, Failed, Sent};
        for (asked, taken, remote, end) in [
            (true, Some(true), false, Copied),
            (false, Some(true), false, Copied),
            (true, Some(false), false, Failed),
            // No clipboard program (Linux), or over ssh, where it is another machine's.
            (true, None, false, Sent),
            (true, Some(true), true, Sent),
            (true, Some(false), true, Sent),
            (false, None, false, Failed),
            (false, Some(true), true, Failed),
        ] {
            let said = ended(asked, taken, remote);
            assert_eq!(said, end, "{asked} {taken:?} {remote}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_is_missing_or_fails_took_nothing() {
        assert!(hand_to("/bin/cat", "words"));
        assert!(!hand_to("/usr/bin/false", "words"));
        assert!(!hand_to("/no/such/program", "words"));
    }
}
