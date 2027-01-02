//! The program writer in `tests/support/exec_script.rs`, under the load that broke the plain write.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Threads that fork all the while. Dropping this sets `stop` and joins every thread started so
/// far, so a panic in the test body cannot leave them starting shells under the rest of the suite.
struct Forkers {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Forkers {
    fn new(stop: Arc<AtomicBool>) -> Self {
        Self {
            stop,
            threads: Vec::new(),
        }
    }

    fn start_one(&mut self) {
        let stop = self.stop.clone();
        self.threads.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let _ = Command::new("/bin/sh").args(["-c", ":"]).status();
            }
        }));
    }
}

impl Drop for Forkers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// A panic in the body must not leave the threads running: the guard stops and joins them.
#[test]
fn a_panic_in_the_body_still_stops_and_joins_the_forkers() {
    let stop = Arc::new(AtomicBool::new(false));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut forkers = Forkers::new(stop.clone());
        forkers.start_one();
        forkers.start_one();
        panic!("the body failed");
    }));
    assert!(outcome.is_err());
    assert!(stop.load(Ordering::Relaxed));
    // Each thread held a clone of the flag; joined threads have dropped theirs.
    assert_eq!(Arc::strong_count(&stop), 1);
}
