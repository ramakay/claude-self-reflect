//! What ends a pane's wait early, besides its terminal: a hook's wake in the wake pipe, and a word
//! from herdr's event thread, which rings the same pipe. With it a pane that nobody touches can
//! wait longer between two looks, and still hears of both at once.
use super::wake::Listener;
use std::{
    fs::File,
    io::Write,
    os::fd::RawFd,
    sync::{
        atomic::{AtomicI32, Ordering},
        Mutex, PoisonError,
    },
    time::Duration,
};

/// How long the loop waits at most, and how long after the last touch it may wait `CALM`.
const LIVELY: Duration = Duration::from_millis(200);
const CALM: Duration = Duration::from_millis(500);
pub(super) const CALM_AFTER: Duration = Duration::from_secs(10);

static PIPE: AtomicI32 = AtomicI32::new(-1);
static ROPE: Mutex<Option<File>> = Mutex::new(None);

/// The bell of this process's pane, until it is dropped. It goes before the pipe does.
pub(super) struct Bell(());
impl Bell {
    pub fn hang(pipe: &Listener) -> Option<Self> {
        // The pane's own write end also keeps a pipe without writers from reading as hung up.
        let rope = pipe.hold_open()?;
        *ROPE.lock().unwrap_or_else(PoisonError::into_inner) = Some(rope);
        PIPE.store(pipe.fd(), Ordering::Relaxed);
        Some(Self(()))
    }
}
impl Drop for Bell {
    fn drop(&mut self) {
        PIPE.store(-1, Ordering::Relaxed);
        *ROPE.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// End the wait. The byte is no wake: `Listener::take` reads over it.
pub(super) fn ring() {
    if let Some(rope) = &mut *ROPE.lock().unwrap_or_else(PoisonError::into_inner) {
        let _ = rope.write(b".");
    }
}

/// The descriptor to wait on. -1, which `poll` passes over: no bell hangs.
pub(super) fn pipe() -> RawFd {
    PIPE.load(Ordering::Relaxed)
}

/// The longest wait for a pane last touched this long ago.
pub(super) fn longest(quiet: Duration) -> Duration {
    if pipe() >= 0 && quiet >= CALM_AFTER {
        CALM
    } else {
        LIVELY
    }
}

/// How often a pane last touched this long ago asks herdr which session its agent pane runs. Each
/// time runs herdr's command twice, and in a pane at rest that cost as much as all the rest. `news`:
/// a turn or a status changed since the last time.
pub(super) fn follow(quiet: Duration, news: bool) -> Duration {
    Duration::from_secs(if quiet >= CALM_AFTER && !news { 15 } else { 5 })
}

/// How often a wait this long looks at what does not end it, such as a resize.
pub(super) fn looks(wait: Duration) -> Duration {
    if wait > LIVELY {
        wait
    } else {
        LIVELY / 2
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        wake,
        watch::{wait_on, Input},
    };
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_calm_wait_is_longer_and_a_wake_or_herdr_ends_it_at_once() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("panes")).unwrap();
        let mut pipe = Listener::open(d.path(), "s").unwrap();
        assert_eq!(longest(CALM_AFTER), LIVELY, "no bell, no long wait");
        // A terminal nobody types into.
        let mut tty = [0; 2];
        assert_eq!(unsafe { libc::pipe(tty.as_mut_ptr()) }, 0);
        {
            let _bell = Bell::hang(&pipe).unwrap();
            assert_eq!(longest(CALM_AFTER), CALM, "nobody touched it");
            assert_eq!(longest(Duration::ZERO), LIVELY, "just touched");
            assert_eq!(wait_on(tty[0], Duration::from_millis(60)), Input::Quiet);
            for a_wake in [true, false] {
                if a_wake {
                    assert!(wake::notify(d.path(), "s", wake::Kind::Now));
                } else {
                    ring();
                }
                let start = Instant::now();
                assert_eq!(wait_on(tty[0], Duration::from_secs(20)), Input::Rung);
                assert!(start.elapsed() < Duration::from_secs(10));
                // herdr's word is no wake, and neither rings twice.
                assert_eq!(pipe.take(), (a_wake, false));
                assert_eq!(wait_on(tty[0], Duration::ZERO), Input::Quiet);
            }
        }
        assert_eq!(longest(CALM_AFTER), LIVELY);
        for fd in tty {
            unsafe { libc::close(fd) };
        }
    }

    #[test]
    fn a_pane_at_rest_asks_for_its_session_less_often_until_it_hears_of_it() {
        let secs = |quiet, news| follow(quiet, news).as_secs();
        assert_eq!(secs(Duration::ZERO, false), 5);
        assert_eq!(secs(CALM_AFTER, false), 15);
        assert_eq!(secs(CALM_AFTER, true), 5);
    }
}
