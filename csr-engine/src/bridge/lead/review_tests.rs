use std::time::{Duration, Instant};

/// A delivery check right after an earlier hook released its locks. A child forked by another
/// test thread holds a copy of a flock until it execs (see `try_lock_briefly`), so a free lock
/// can read busy for a moment on Linux; the handoff stays pending for the next hook. Retry an
/// attempt that wrote nothing and is not `done`, for up to 250 ms. `hook` sets the flag when it
/// writes; `done` is false only for the busy answer.
pub(super) fn next_hook<T>(
    mut hook: impl FnMut(&std::cell::Cell<bool>) -> T,
    done: impl Fn(&T) -> bool,
) -> T {
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        let wrote = std::cell::Cell::new(false);
        let out = hook(&wrote);
        if done(&out) || wrote.get() || Instant::now() >= deadline {
            return out;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
